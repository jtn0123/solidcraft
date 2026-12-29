//! Self-contained HTML engineering report for one solved study, written in plain Rust.
//!
//! One file with no external links: inline CSS, inline SVG charts (the scaled-Jacobian histogram
//! and the convergence trend) and an optional base64 PNG screenshot. It carries everything needed
//! to reproduce the numbers: SolidCraft and worker versions, the worker fingerprint and all four
//! staleness hashes, the material and where it came from, every support and load, the results
//! with their trust indicators, the convergence table and every warning. The safety assessment
//! distinguishes diagnostic estimates from withheld margins and converged results. A thermal result
//! adds a Thermal Results section (temperatures, heat flux and heat balance); a pure thermal
//! study shows no stress or safety factor, a thermal-stress study shows both. A nonlinear static
//! result (Phase 4A) adds a Nonlinear Static Results section: convergence, the load reached, the
//! largest plastic strain, an inline SVG load-factor against maximum-displacement curve and the
//! contact pairs' table, with the nonlinear settings, hardening modulus and contact pairs in the
//! setup. A transient thermal result (Phase 4C) adds a Transient Thermal Results section (time
//! span, steps, initial and final temperature range and an inline SVG minimum/maximum temperature
//! against time chart) and shows no stress; a harmonic result adds a Harmonic Frequency Response
//! Results section (sweep, damping, the resonance peak and an inline SVG amplitude against
//! frequency curve) in place of the static stress results. A fatigue post-process (Phase 5C)
//! adds a Fatigue (S–N) Life Results section (load ratio, mean stress correction, shortest
//! life, largest damage and smallest fatigue safety factor), and a thin-wall shell
//! idealization is noted in the mesh settings. A SIMP topology optimization result (Phase 5D)
//! adds a Topology Optimization section (target against achieved volume fraction, initial against
//! final compliance and the stiffness gain, iterations and convergence, and an inline SVG
//! compliance against iteration chart) in place of the static stress results. An explicit
//! drop test (Phase 5B) adds a Drop Test Results section (impact velocity, duration, peak stress,
//! deceleration and contact force, energy balance and inline SVG energy and stress against time
//! charts); a random vibration result adds a Random Vibration (PSD) Results section (input RMS,
//! modes superposed, 1σ and 3σ displacement and stress, and inline SVG input PSD and modal RMS
//! charts); a nonlinear study notes arc-length (Riks) control and a bolt preload sequence. A CFD
//! study (Phase 5A) adds a CFD Airflow & Conjugate Heat Transfer section (flow mode, grid,
//! convergence method, Reynolds number, peak speed, pressure drop, drag, transverse force, fluid and
//! solid temperatures of a conjugate heat transfer solve, and inline SVG streamline plots in two
//! planes through the flow direction) in place of the static stress results.

use std::fmt::Write as _;
use std::path::Path;

use fx_fea_types::{
    ConvergenceReport, ConvergenceVerdict, FatigueSurface, FeaStudy, ImpactConvergence, PROTOCOL_VERSION, SafetyAssessment, SafetyStatus,
    WireAnalysisType, WireBucklingSummary, WireCfdSummary, WireDropHistoryPoint, WireDropSummary, WireDropVelocityMode, WireFatigueConfig,
    WireFatigueGoverning, WireFatigueNotchEstimate, WireFatigueScatter, WireFatigueSummary, WireFlowAxis, WireFlowMode, WireHarmonicPoint,
    WireHarmonicSummary, WireIncrementPoint, WireLocalMeshSize, WireMaterial, WireMeanStressCorrection, WireMeshQuality, WireModalSummary,
    WireModeInfo, WireNonlinearSummary, WirePsdSummary, WireStreamline, WireSymmetryAxis, WireThermalSummary, WireTimeTempPoint, WireTopologySummary,
    WireTransientThermalSummary, WireWorkerInfo,
};
use serde_json::Value;

use crate::fatigue_cycle::{StressSource, stress_sources};
use crate::fatigue_data::{WELD_NOTE, curve_end, used_endurance_pa as used_se};
use crate::worker::CompletedSolve;

/// Largest screenshot embedded (bytes).
pub const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;

/// The eight bytes every PNG starts with.
pub const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Everything one report shows.
#[derive(Debug, Clone, Copy)]
pub struct HtmlReportInput<'a> {
    /// SolidCraft's version (`CARGO_PKG_VERSION` of the app).
    pub solidcraft_version: &'a str,
    /// The worker's identity, when it could be asked.
    pub worker_info: Option<&'a WireWorkerInfo>,
    pub study: &'a FeaStudy,
    /// The material the study solved with.
    pub material: &'a WireMaterial,
    /// `material` is the body's CAD material (else the study's own override).
    pub material_from_cad: bool,
    pub completed: &'a CompletedSolve,
    /// A multi-body study's bodies, in order: world name, solved-with material and whether that
    /// is the body's CAD material (empty for a single-body study).
    pub body_materials: &'a [(String, WireMaterial, bool)],
    pub convergence: Option<&'a ConvergenceReport>,
    /// A PNG screenshot to embed (refused unless it starts with [`PNG_MAGIC`]).
    pub screenshot_png: Option<&'a [u8]>,
}

/// Optional preparation and provenance metadata attached to an HTML report without altering
/// [`HtmlReportInput`] struct literals in existing callers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportMeta {
    /// Effective curve tessellation tolerance used during geometry preparation
    /// (e.g. `"Relative 0.01"` or `"Absolute 0.05 mm"`).
    pub curve_tolerance: Option<String>,
    /// Requested or base/Medium solve hash when the report also ran mesh convergence and reports
    /// headline values from the Fine mesh level.
    pub base_solve_hash: Option<String>,
}

impl ReportMeta {
    /// Format a [`solidcraft_exchange::Tolerance`] into a human-readable curve-tolerance label.
    #[must_use]
    pub fn format_tolerance(tolerance: solidcraft_exchange::Tolerance) -> String {
        match tolerance {
            solidcraft_exchange::Tolerance::Relative(rel) => format!("Relative {}", fmt_sig(rel)),
            solidcraft_exchange::Tolerance::Absolute(mm) => format!("Absolute {} mm", fmt_sig(mm)),
            _ => "Custom".to_owned(),
        }
    }

    /// Build metadata carrying the formatted effective geometry curve tolerance.
    #[must_use]
    pub fn with_curve_tolerance(tolerance: solidcraft_exchange::Tolerance) -> Self {
        Self { curve_tolerance: Some(Self::format_tolerance(tolerance)), base_solve_hash: None }
    }

    /// Build metadata carrying a pre-formatted geometry curve tolerance label.
    #[must_use]
    pub fn with_curve_tolerance_label(label: impl Into<String>) -> Self {
        Self { curve_tolerance: Some(label.into()), base_solve_hash: None }
    }

    /// Attach the requested or base/Medium solve hash (displayed alongside the Fine headline hash
    /// when a convergence study is included).
    #[must_use]
    pub fn with_base_solve_hash(mut self, hash: impl Into<String>) -> Self {
        self.base_solve_hash = Some(hash.into());
        self
    }
}

/// Escape text for HTML element content and quoted attributes.
#[must_use]
pub fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() && c != '\n' && c != '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Standard base64 (RFC 4648, padded).
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let sym = |i: u32| ALPHABET.get((i & 63) as usize).map_or('A', |b| char::from(*b));
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk.first().copied().unwrap_or(0));
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(sym(n >> 18));
        out.push(sym(n >> 12));
        out.push(if chunk.len() > 1 { sym(n >> 6) } else { '=' });
        out.push(if chunk.len() > 2 { sym(n) } else { '=' });
    }
    out
}

fn fmt_sig(v: f64) -> String {
    if !v.is_finite() {
        return "—".to_owned();
    }
    let a = v.abs();
    if a != 0.0 && !(1e-3..1e6).contains(&a) {
        return format!("{v:.4e}");
    }
    let fixed = format!("{v:.4}");
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" { "0".to_owned() } else { trimmed.to_owned() }
}

fn mpa(pa: f64) -> String {
    format!("{} MPa", fmt_sig(pa * 1e-6))
}

fn mm(m: f64) -> String {
    format!("{} mm", fmt_sig(m * 1e3))
}

fn vec3(v: [f64; 3], unit: &str) -> String {
    format!("({}, {}, {}) {unit}", fmt_sig(v[0]), fmt_sig(v[1]), fmt_sig(v[2]))
}

fn row(out: &mut String, label: &str, value: &str) {
    let _ = writeln!(out, "<tr><th>{}</th><td>{}</td></tr>", html_escape(label), html_escape(value));
}

const STYLE: &str = "body{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;background:#f6f7f9;color:#1d2330}\
main{max-width:960px;margin:0 auto;padding:24px}h1{font-size:22px;margin:0 0 4px}h2{font-size:16px;margin:28px 0 8px;\
border-bottom:1px solid #d5d9e0;padding-bottom:4px}.sub{color:#5b6475;font-size:13px}table{border-collapse:collapse;width:100%;\
font-size:13px;background:#fff}th,td{text-align:left;padding:5px 8px;border-bottom:1px solid #e4e7ec;vertical-align:top}\
th{width:38%;color:#3b4456;font-weight:600}table.grid th{width:auto;background:#eef0f4}.num{font-variant-numeric:tabular-nums}\
.banner{margin:16px 0;padding:14px 16px;border-radius:6px;font-size:14px}.withheld{background:#fde8e8;border:2px solid #c62828;\
color:#7f1010}.withheld strong{font-size:17px;display:block;margin-bottom:4px}.ok{background:#e7f6ec;border:1px solid #2e7d32;\
color:#1b4d20}.warn{background:#fff4e0;border:1px solid #c77700;color:#5c3800}ul{font-size:13px;margin:4px 0;padding-left:20px}\
code{font-size:12px;word-break:break-all}svg{background:#fff;border:1px solid #e4e7ec;border-radius:4px}\
.badge{display:inline-block;padding:1px 7px;border-radius:9px;font-size:11px;font-weight:600}.rigid{background:#eceff3;\
color:#3b4456;border:1px solid #9aa3b5}.elastic{background:#e3eefb;color:#0d3c78;border:1px solid #1565c0}\
.critical{background:#fde8e8;color:#7f1010;border:1px solid #c62828}.caution{background:#fff4e0;color:#5c3800;border:1px solid #c77700}\
.margin{background:#e7f6ec;color:#1b4d20;border:1px solid #2e7d32}\
img.shot{max-width:100%;border:1px solid #d5d9e0;border-radius:4px}footer{margin-top:32px;font-size:12px;color:#5b6475}";

/// One support's or load's row: its kind, name and faces (resolving body-qualified `face_refs`
/// cleanly as `Body :: Face`), then its remaining SI values.
fn item_rows(out: &mut String, input: &HtmlReportInput<'_>, items: &[Value]) {
    if items.is_empty() {
        out.push_str("<p class=\"sub\">None.</p>\n");
        return;
    }
    out.push_str("<table class=\"grid\"><tr><th>Kind</th><th>Name</th><th>Faces</th><th>Values (SI)</th></tr>\n");
    for item in items {
        let get = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let ref_faces: Vec<String> = item
            .get("face_refs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value::<fx_fea_types::WireFaceRef>(v.clone()).ok())
                    .map(|r| face_ref_label(input, &r))
                    .collect()
            })
            .unwrap_or_default();
        let faces = if !ref_faces.is_empty() {
            ref_faces.join(", ")
        } else if let Some(names) = item.get("face_names").and_then(Value::as_array) {
            let list: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            if !list.is_empty() && input.study.is_multibody() {
                let body0 = input.completed.bodies.first().cloned().unwrap_or_else(|| crate::assembly::study_body_label(input.study, 0));
                list.into_iter().map(|f| format!("{body0} :: {f}")).collect::<Vec<_>>().join(", ")
            } else {
                list.join(", ")
            }
        } else if let Some(body_idx) = item.get("body").and_then(Value::as_u64).and_then(|u| usize::try_from(u).ok()) {
            let bname = input.completed.bodies.get(body_idx).cloned().unwrap_or_else(|| crate::assembly::study_body_label(input.study, body_idx));
            format!("(body: {bname})")
        } else {
            "(whole body)".to_owned()
        };
        let values = item
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "kind" | "name" | "face_names" | "face_refs"))
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
            html_escape(&get("kind").replace('_', " ")),
            html_escape(&get("name")),
            html_escape(&faces),
            html_escape(&values)
        );
    }
    out.push_str("</table>\n");
}

/// Whether every body in `study` is solved with a thin-wall shell idealization.
fn is_all_shell(study: &FeaStudy) -> bool {
    if study.is_multibody() { !study.bodies.is_empty() && study.bodies.iter().all(|b| b.shell.is_some()) } else { study.shell.is_some() }
}

/// Whether at least one body in `study` uses a thin-wall shell idealization.
fn has_any_shell(study: &FeaStudy) -> bool {
    study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some())
}

/// Short element-family tag shown in the Mesh summary row (never calls a shell mesh `Tet10`).
fn mesh_element_tag(study: &FeaStudy) -> String {
    let solid = if study.mesh.quadratic { "Tet10" } else { "Tet4" };
    if is_all_shell(study) {
        "Shell (Tri3)".to_owned()
    } else if has_any_shell(study) {
        format!("Mixed Shell / {solid}")
    } else {
        solid.to_owned()
    }
}

/// Descriptive element-family label for the Mesh settings table.
fn element_family_label(study: &FeaStudy) -> String {
    let solid = if study.mesh.quadratic { "Quadratic (Tet10)" } else { "Linear (Tet4)" };
    if is_all_shell(study) {
        "Thin-wall shell (DKT/MITC triangular shell, 6 DOF/node)".to_owned()
    } else if has_any_shell(study) {
        format!("Mixed: thin-wall shell (DKT/MITC Tri) and {solid} solid bodies")
    } else {
        solid.to_owned()
    }
}

/// Format the faces targeted by a local mesh refinement, resolving body-qualified `face_refs`
/// cleanly as `Body :: Face`.
fn local_size_faces(input: &HtmlReportInput<'_>, local: &WireLocalMeshSize, body_index: Option<usize>) -> String {
    if !local.face_refs.is_empty() {
        return local.face_refs.iter().map(|r| face_ref_label(input, r)).collect::<Vec<_>>().join(", ");
    }
    if let Some(bi) = body_index {
        let bname = input.completed.bodies.get(bi).cloned().unwrap_or_else(|| crate::assembly::study_body_label(input.study, bi));
        return local.face_names.iter().map(|f| format!("{bname} :: {f}")).collect::<Vec<_>>().join(", ");
    }
    if input.study.is_multibody() && !local.face_names.is_empty() {
        let body0 = input.completed.bodies.first().cloned().unwrap_or_else(|| crate::assembly::study_body_label(input.study, 0));
        return local.face_names.iter().map(|f| format!("{body0} :: {f}")).collect::<Vec<_>>().join(", ");
    }
    local.face_names.join(", ")
}

/// Human-readable source label for body `index`'s solved material in a multi-body study.
fn body_material_source(study: &FeaStudy, index: usize, from_cad: bool) -> &'static str {
    if from_cad {
        return "CAD body material";
    }
    match study.bodies.get(index) {
        Some(sb) if sb.use_cad_material => "Fallback: CAD body has no material",
        Some(sb) if sb.material.is_some() => "Body override",
        Some(_) => "Study default",
        None => "Study override",
    }
}

/// Inline SVG bar chart of the five scaled-Jacobian bins.
#[must_use]
pub fn jacobian_histogram_svg(quality: &WireMeshQuality) -> String {
    const LABELS: [&str; 5] = ["<0.2", "0.2–0.4", "0.4–0.6", "0.6–0.8", "≥0.8"];
    const FILLS: [&str; 5] = ["#c62828", "#ef6c00", "#f9a825", "#7cb342", "#2e7d32"];
    let (w, h, pad, base) = (420.0_f64, 170.0_f64, 30.0_f64, 140.0_f64);
    let peak = quality.jacobian_bins.iter().copied().max().unwrap_or(0).max(1) as f64;
    let slot = (w - 2.0 * pad) / 5.0;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Scaled Jacobian histogram\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{pad}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - pad);
    for (i, count) in quality.jacobian_bins.iter().enumerate() {
        let bar_h = (*count as f64 / peak) * (base - 20.0);
        let x = pad + slot * i as f64 + slot * 0.15;
        let bw = slot * 0.7;
        let fill = FILLS.get(i).copied().unwrap_or("#7cb342");
        let label = LABELS.get(i).copied().unwrap_or("");
        let _ = writeln!(svg, "<rect x=\"{x:.1}\" y=\"{:.1}\" width=\"{bw:.1}\" height=\"{bar_h:.1}\" fill=\"{fill}\"/>", base - bar_h);
        let cx = x + bw / 2.0;
        let _ = writeln!(svg, "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\">{count}</text>", base - bar_h - 4.0);
        let _ = writeln!(svg, "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\" fill=\"#3b4456\">{label}</text>", base + 16.0);
    }
    svg.push_str("</svg>\n");
    svg
}

/// Inline SVG line chart of the tracked stress over the convergence levels.
#[must_use]
pub fn convergence_chart_svg(report: &ConvergenceReport) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 190.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 150.0_f64);
    let values: Vec<f64> = report.levels.iter().map(|l| l.tracked_von_mises_pa * 1e-6).collect();
    let finite = values.iter().copied().filter(|v| v.is_finite());
    let hi = finite.clone().fold(f64::NEG_INFINITY, f64::max);
    let lo = finite.fold(f64::INFINITY, f64::min);
    let (lo, hi) = if hi.is_finite() && lo.is_finite() { (lo.min(0.0), hi.max(lo + 1e-9)) } else { (0.0, 1.0) };
    let n = values.len().max(2) as f64;
    let step = (w - left - right) / (n - 1.0);
    let x_at = |i: usize| left + step * i as f64;
    let y_at = |v: f64| if v.is_finite() { base - (v - lo) / (hi - lo) * (base - top) } else { base };
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Tracked stress against mesh level\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>", left - 4.0, top + 4.0, fmt_sig(hi));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>", left - 4.0, base, fmt_sig(lo));
    let _ = writeln!(svg, "<text x=\"6\" y=\"{:.1}\" font-size=\"11\" transform=\"rotate(-90 6 {:.1})\">MPa</text>", top + 60.0, top + 60.0);
    let stroke = match report.verdict {
        ConvergenceVerdict::Converged => "#2e7d32",
        ConvergenceVerdict::Refining => "#c77700",
        ConvergenceVerdict::ProbablySingular => "#c62828",
    };
    let points: Vec<String> = values.iter().enumerate().map(|(i, v)| format!("{:.1},{:.1}", x_at(i), y_at(*v))).collect();
    let _ = writeln!(svg, "<polyline points=\"{}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"2\"/>", points.join(" "));
    for (i, (v, level)) in values.iter().zip(&report.levels).enumerate() {
        let (x, y) = (x_at(i), y_at(*v));
        let _ = writeln!(svg, "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"4\" fill=\"{stroke}\"/>");
        let _ = writeln!(svg, "<text x=\"{x:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\">{}</text>", y - 8.0, fmt_sig(*v));
        let _ = writeln!(
            svg,
            "<text x=\"{x:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\" fill=\"#3b4456\">{}</text>",
            base + 16.0,
            html_escape(&level.label)
        );
    }
    svg.push_str("</svg>\n");
    svg
}

fn verdict_label(v: ConvergenceVerdict) -> &'static str {
    match v {
        ConvergenceVerdict::Converged => "Converged",
        ConvergenceVerdict::Refining => "Still refining",
        ConvergenceVerdict::ProbablySingular => "Probable stress singularity",
    }
}

/// Whether the report withholds the safety factor.
#[must_use]
pub fn safety_factor_withheld(input: &HtmlReportInput<'_>) -> bool {
    matches!(report_factor(input), crate::HeadlineSafetyFactor::Withheld)
}

fn report_factor(input: &HtmlReportInput<'_>) -> crate::HeadlineSafetyFactor {
    let summary = &input.completed.summary;
    if crate::sweep::load_factor_mismatch(input.study, summary).is_some() || input.study.analysis.is_drop_test() {
        return crate::HeadlineSafetyFactor::Withheld;
    }
    crate::headline_safety_factor(summary, input.convergence)
}

fn safety_status(status: SafetyStatus) -> &'static str {
    match status {
        SafetyStatus::Diagnostic => "Diagnostic",
        SafetyStatus::NoContact => "No contact",
        SafetyStatus::Unavailable => "Unavailable",
        SafetyStatus::Converged => "Converged",
        SafetyStatus::Unresolved => "Unresolved",
        SafetyStatus::Singular => "Singular",
    }
}

fn safety_rows(out: &mut String, assessment: &SafetyAssessment) {
    row(out, "Safety status", safety_status(assessment.status));
    row(out, "Safety assessment reason", &assessment.reason);
}

fn withheld_label(status: SafetyStatus) -> &'static str {
    match status {
        SafetyStatus::Singular => "WITHHELD — probable stress singularity",
        SafetyStatus::Unresolved => "WITHHELD — unresolved",
        SafetyStatus::Unavailable => "WITHHELD — unavailable",
        SafetyStatus::NoContact => "WITHHELD — no contact",
        SafetyStatus::Diagnostic => "WITHHELD — diagnostic only",
        SafetyStatus::Converged => "WITHHELD",
    }
}

fn body_withheld_label(status: SafetyStatus) -> &'static str {
    if status == SafetyStatus::Singular { "WITHHELD (probable singularity)" } else { withheld_label(status) }
}

/// The report as one self-contained HTML document.
#[must_use]
pub fn render_html_report(input: &HtmlReportInput<'_>) -> String {
    render_html_report_with_meta(input, &ReportMeta::default())
}

/// Render the self-contained HTML report with optional geometry curve-tolerance and base-solve
/// provenance metadata ([`ReportMeta`]).
#[must_use]
pub fn render_html_report_with_meta(input: &HtmlReportInput<'_>, meta: &ReportMeta) -> String {
    let study = input.study;
    let done = input.completed;
    let sum = &done.summary;
    let assessment = crate::study_safety_assessment(study, sum, input.convergence);
    let modal = sum.modal.as_ref();
    let buckling = sum.buckling.as_ref();
    let thermal = sum.thermal.as_ref();
    let transient = sum.transient_thermal.as_ref();
    let harmonic = sum.harmonic.as_ref();
    let is_transient = transient.is_some() || study.analysis.is_transient_thermal();
    let is_harmonic = harmonic.is_some() || study.analysis.is_harmonic();
    let topology = sum.topology.as_ref();
    let is_topology = topology.is_some() || study.analysis.is_topology();
    let drop_test = sum.drop_test.as_ref();
    let is_drop = drop_test.is_some() || study.analysis.is_drop_test();
    let psd = sum.psd.as_ref();
    let is_psd = psd.is_some() || study.analysis.is_random_vibration();
    let cfd = sum.cfd.as_ref();
    let is_cfd = cfd.is_some() || study.analysis.is_cfd();
    // A pure thermal result (steady or transient) carries no stress field (no stress,
    // displacement or safety factor); neither does a CFD result.
    let pure_thermal = study.analysis.is_thermal() || is_transient || is_cfd;
    // Mode shapes, temperatures and harmonic amplitudes carry no static stress field to check.
    // A topology layout's penalized stresses are not a design check either.
    // Drop test and random vibration stresses are dynamic peaks and statistics, not a static check.
    let mode_result = modal.is_some() || buckling.is_some() || is_harmonic || is_topology || is_drop || is_psd;
    let analysis_label = if is_cfd {
        "CFD airflow &amp; conjugate heat transfer"
    } else if is_drop {
        "Explicit dynamics drop test"
    } else if is_psd {
        "Random vibration (PSD) analysis"
    } else if is_topology {
        "Topology optimization (SIMP)"
    } else if is_transient {
        "Transient thermal analysis"
    } else if is_harmonic {
        "Harmonic frequency response analysis"
    } else if buckling.is_some() || study.analysis.is_buckle() {
        "Linear buckling analysis"
    } else if modal.is_some() || study.analysis.is_modal() {
        "Modal (natural frequency) analysis"
    } else if pure_thermal {
        "Steady thermal analysis"
    } else if study.analysis.is_thermal_stress() {
        "Thermal stress analysis"
    } else if sum.nonlinear.is_some() || study.analysis.is_nonlinear() {
        "Nonlinear static analysis"
    } else {
        "Linear static analysis"
    };
    let nonlinear = sum.nonlinear.as_ref();
    let mut out = String::with_capacity(32 * 1024);
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    let _ = writeln!(out, "<title>{} — SolidCraft FEA report</title>", html_escape(&study.name));
    let _ = writeln!(out, "<style>{STYLE}</style>\n</head>\n<body>\n<main>");
    let _ = writeln!(out, "<h1>{}</h1>", html_escape(&study.name));
    let _ = writeln!(
        out,
        "<div class=\"sub\">{} of body <strong>{}</strong> · study <code>{}</code> · SolidCraft {}</div>",
        analysis_label,
        html_escape(&done.body),
        html_escape(&study.id),
        html_escape(input.solidcraft_version)
    );

    if is_cfd {
        match cfd {
            Some(c) => cfd_results(&mut out, study, sum, c),
            None => out.push_str("<h2>CFD Airflow &amp; Conjugate Heat Transfer</h2>\n<p class=\"sub\">The worker reported no CFD results.</p>\n"),
        }
    } else if is_drop {
        match drop_test {
            Some(d) => drop_results(&mut out, sum, d, &assessment),
            None => out.push_str("<h2>Drop Test Results</h2>\n<p class=\"sub\">The worker reported no drop test results.</p>\n"),
        }
    } else if is_psd {
        match psd {
            Some(p) => psd_results(&mut out, study, sum, p, &assessment),
            None => out.push_str("<h2>Random Vibration (PSD) Results</h2>\n<p class=\"sub\">The worker reported no random vibration results.</p>\n"),
        }
    } else if is_topology {
        match topology {
            Some(t) => topology_results(&mut out, sum, t),
            None => out.push_str("<h2>Topology Optimization</h2>\n<p class=\"sub\">The worker reported no topology optimization results.</p>\n"),
        }
    } else if is_transient {
        match transient {
            Some(tr) => transient_results(&mut out, study, sum, tr),
            None => out.push_str("<h2>Transient Thermal Results</h2>\n<p class=\"sub\">The worker reported no transient thermal results.</p>\n"),
        }
    } else if is_harmonic {
        match harmonic {
            Some(h) => harmonic_results(&mut out, sum, h),
            None => out
                .push_str("<h2>Harmonic Frequency Response Results</h2>\n<p class=\"sub\">The worker reported no frequency response results.</p>\n"),
        }
    } else if let Some(buckling) = buckling {
        buckling_results(&mut out, study, sum, buckling);
    } else if let Some(modal) = modal {
        modal_results(&mut out, study, sum, modal);
    } else {
        if let Some(thermal) = thermal {
            thermal_results(&mut out, study, sum, thermal, &report_bodies(input));
        } else if pure_thermal {
            out.push_str("<h2>Thermal Results</h2>\n<p class=\"sub\">The worker reported no thermal results.</p>\n");
        }
        if !pure_thermal {
            static_results(&mut out, input, &assessment);
        }
        if let Some(nl) = nonlinear {
            nonlinear_results(&mut out, input, nl);
        }
        if let Some(fatigue) = sum.fatigue.as_ref() {
            fatigue_results(&mut out, input, fatigue, &assessment);
        }
    }
    body_tables(&mut out, input, &assessment);

    // Trust indicators.
    out.push_str("<h2>Trust &amp; diagnostics</h2>\n");
    if mode_result || pure_thermal {
        // Stress-jump statistics measure stress error; mode shapes and temperatures carry no stress field.
    } else if let Some(jump) = &sum.stress_jump {
        out.push_str("<table>\n");
        row(&mut out, "Stress-jump error indicator (max, relative)", &format!("{:.1}%", jump.max_jump_rel * 100.0));
        row(&mut out, "Stress-jump error indicator (RMS, relative)", &format!("{:.1}%", jump.rms_jump_rel * 100.0));
        row(&mut out, "Largest stress jump", &mpa(jump.max_jump_pa));
        row(&mut out, "Largest jump at", &vec3([jump.max_jump_pos_m[0] * 1e3, jump.max_jump_pos_m[1] * 1e3, jump.max_jump_pos_m[2] * 1e3], "mm"));
        if !jump.max_jump_faces.is_empty() {
            row(&mut out, "Largest jump next to faces", &jump.max_jump_faces.join(", "));
        }
        out.push_str("</table>\n");
    } else {
        out.push_str("<p class=\"sub\">The worker reported no stress-jump statistics.</p>\n");
    }
    if let Some(q) = &sum.mesh_quality {
        out.push_str("<table>\n");
        row(&mut out, "Scaled Jacobian (min / mean)", &format!("{:.3} / {:.3}", q.min_scaled_jacobian, q.mean_scaled_jacobian));
        row(&mut out, "Dihedral angles (min / max)", &format!("{:.1}° / {:.1}°", q.min_dihedral_deg, q.max_dihedral_deg));
        row(&mut out, "Radius ratio (min)", &format!("{:.3}", q.min_radius_ratio));
        row(&mut out, "Slivers / inadmissible elements", &format!("{} / {}", q.sliver_count, q.inadmissible_count));
        out.push_str("</table>\n<p class=\"sub\">Elements per scaled-Jacobian bin:</p>\n");
        out.push_str(&jacobian_histogram_svg(q));
    } else {
        let _ = writeln!(out, "<p class=\"sub\">Minimum scaled Jacobian {:.3}.</p>", sum.min_scaled_jacobian);
    }

    // Impact evidence compares independent time and mesh refinements, not a static stress field.
    if let Some(impact) = input.convergence.and_then(|c| c.impact.as_ref()) {
        impact_results(&mut out, impact, &assessment);
    } else if let Some(c) = input.convergence {
        out.push_str("<h2>Mesh convergence study</h2>\n");
        let _ = writeln!(
            out,
            "<p class=\"sub\">Tracked: {} · verdict <strong>{}</strong> · displacement change {:.2}% · stress change {:.2}% (Medium → Fine)</p>",
            html_escape(c.tracked_target.as_deref().unwrap_or("global peak von Mises")),
            verdict_label(c.verdict),
            c.disp_change_rel * 100.0,
            c.stress_change_rel * 100.0
        );
        out.push_str(
            "<table class=\"grid num\"><tr><th>Level</th><th>Element size</th><th>Elements</th><th>Nodes</th><th>DOFs</th>\
             <th>Max displacement</th><th>Tracked von Mises</th><th>Peak (avg)</th><th>Peak (unavg)</th><th>Stress jump</th>\
             <th>Min SJ</th><th>Time</th><th>Needs review</th></tr>\n",
        );
        for l in &c.levels {
            let review = match (l.stress_requires_review, l.displacement_requires_review) {
                (true, Some(true)) => "Stress and displacement",
                (true, _) => "Stress",
                (false, Some(true)) => "Displacement",
                (false, _) => "—",
            };
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{:.1}%</td><td>{:.3}</td><td>{} ms</td><td>{review}</td></tr>",
                html_escape(&l.label),
                mm(l.target_size_m),
                l.element_count,
                l.node_count,
                l.dof_count,
                mm(l.max_displacement_m),
                mpa(l.tracked_von_mises_pa),
                mpa(l.global_max_von_mises_pa),
                mpa(l.max_unaveraged_von_mises_pa),
                l.stress_jump_rel * 100.0,
                l.min_scaled_jacobian,
                l.elapsed_ms
            );
        }
        out.push_str("</table>\n");
        out.push_str(&convergence_chart_svg(c));
    }

    // Setup: Material (per-body table for multi-body assemblies, vertical table for single-body).
    out.push_str("<h2>Material</h2>\n");
    if !input.body_materials.is_empty() {
        let any_hardening = input.body_materials.iter().any(|(_, m, _)| m.hardening_modulus_pa.is_some());
        let any_thermal = study.analysis.uses_thermal()
            || input.body_materials.iter().any(|(_, m, _)| m.conductivity_w_m_k.is_some() || m.thermal_expansion_1_k.is_some());
        let any_cp = study.analysis.is_transient_thermal() || input.body_materials.iter().any(|(_, m, _)| m.specific_heat_j_kg_k.is_some());
        let any_ref_t = input.body_materials.iter().any(|(_, m, _)| m.reference_temp_c.is_some());
        out.push_str("<table class=\"grid\" id=\"material-table\"><tr><th>Body</th><th>Material</th><th>Source</th><th>Young&#39;s modulus</th><th>Poisson&#39;s ratio</th><th>Density</th><th>Yield strength</th>");
        if any_hardening {
            out.push_str("<th>Hardening</th>");
        }
        if any_thermal {
            out.push_str("<th>Conductivity</th><th>Thermal expansion</th>");
        }
        if any_cp {
            out.push_str("<th>Specific heat</th>");
        }
        if any_ref_t {
            out.push_str("<th>Ref. temp</th>");
        }
        out.push_str("</tr>\n");
        for (index, (body_name, m, from_cad)) in input.body_materials.iter().enumerate() {
            let source = body_material_source(study, index, *from_cad);
            let _ = write!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{} GPa</td><td>{}</td><td>{}</td><td>{}</td>",
                html_escape(body_name),
                html_escape(&m.name),
                html_escape(source),
                html_escape(&fmt_sig(m.young_pa * 1e-9)),
                html_escape(&fmt_sig(m.poisson)),
                html_escape(&m.density_kg_m3.map_or_else(|| "—".to_owned(), |d| format!("{} kg/m³", fmt_sig(d)))),
                html_escape(&m.yield_pa.map_or_else(|| "—".to_owned(), mpa)),
            );
            if any_hardening {
                let text = match m.hardening_modulus_pa {
                    Some(h) if h > 0.0 => format!("{} GPa", fmt_sig(h * 1e-9)),
                    Some(_) => "0 (perfectly plastic)".to_owned(),
                    None => "—".to_owned(),
                };
                let _ = write!(out, "<td>{}</td>", html_escape(&text));
            }
            if any_thermal {
                let k = m.conductivity_w_m_k.map_or_else(|| "—".to_owned(), |k| format!("{} W/(m·K)", fmt_sig(k)));
                let a = m.thermal_expansion_1_k.map_or_else(|| "—".to_owned(), |a| format!("{} µm/(m·K)", fmt_sig(a * 1e6)));
                let _ = write!(out, "<td>{}</td><td>{}</td>", html_escape(&k), html_escape(&a));
            }
            if any_cp {
                let cp = m.specific_heat_j_kg_k.map_or_else(|| "—".to_owned(), |c| format!("{} J/(kg·K)", fmt_sig(c)));
                let _ = write!(out, "<td>{}</td>", html_escape(&cp));
            }
            if any_ref_t {
                let rt = m.reference_temp_c.map_or_else(|| "—".to_owned(), celsius);
                let _ = write!(out, "<td>{}</td>", html_escape(&rt));
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</table>\n");
    } else {
        out.push_str("<table>\n");
        let m = input.material;
        row(&mut out, "Name", &m.name);
        let source = match (input.material_from_cad, input.study.use_cad_material) {
            (true, _) => "CAD body material",
            // Followed CAD, but the body had none: say so, not "override" (the Warnings repeat it).
            (false, true) => "Fallback: the CAD body has no material",
            (false, false) => "Study override",
        };
        row(&mut out, "Source", source);
        row(&mut out, "Young's modulus", &format!("{} GPa", fmt_sig(m.young_pa * 1e-9)));
        row(&mut out, "Poisson's ratio", &fmt_sig(m.poisson));
        row(&mut out, "Density", &m.density_kg_m3.map_or_else(|| "—".to_owned(), |d| format!("{} kg/m³", fmt_sig(d))));
        row(&mut out, "Yield strength", &m.yield_pa.map_or_else(|| "—".to_owned(), mpa));
        if let Some(h) = m.hardening_modulus_pa {
            let text = if h > 0.0 { format!("{} GPa (bilinear isotropic)", fmt_sig(h * 1e-9)) } else { "0 (perfectly plastic)".to_owned() };
            row(&mut out, "Hardening modulus", &text);
        }
        if study.analysis.uses_thermal() || m.conductivity_w_m_k.is_some() || m.thermal_expansion_1_k.is_some() {
            row(&mut out, "Thermal conductivity", &m.conductivity_w_m_k.map_or_else(|| "—".to_owned(), |k| format!("{} W/(m·K)", fmt_sig(k))));
            row(&mut out, "Thermal expansion", &m.thermal_expansion_1_k.map_or_else(|| "—".to_owned(), |a| format!("{} µm/(m·K)", fmt_sig(a * 1e6))));
        }
        if study.analysis.is_transient_thermal() || m.specific_heat_j_kg_k.is_some() {
            row(&mut out, "Specific heat", &m.specific_heat_j_kg_k.map_or_else(|| "—".to_owned(), |c| format!("{} J/(kg·K)", fmt_sig(c))));
        }
        if let Some(t) = m.reference_temp_c {
            row(&mut out, "Material reference temperature", &celsius(t));
        }
        out.push_str("</table>\n");
    }
    let to_values = |v: Vec<Value>| v;
    if study.analysis.uses_thermal() {
        out.push_str("<h2>Thermal Boundary Conditions</h2>\n");
        item_rows(
            &mut out,
            input,
            &to_values(study.constraints.iter().filter(|c| c.is_thermal()).filter_map(|c| serde_json::to_value(c).ok()).collect()),
        );
        out.push_str("<h2>Thermal Loads</h2>\n");
        item_rows(&mut out, input, &to_values(study.loads.iter().filter(|l| l.is_thermal()).filter_map(|l| serde_json::to_value(l).ok()).collect()));
        if let WireAnalysisType::ThermalStress { reference_temp_c } = &study.analysis {
            // The study's value is only the fallback: a body whose material sets its own
            // reference temperature is stress-free at that one (as the worker reports it).
            out.push_str("<h2>Thermal stress settings</h2>\n<table>\n");
            row(&mut out, "Study reference temperature (fallback)", &celsius(*reference_temp_c));
            let reported = sum.thermal.as_ref().map_or(&[][..], |t| t.body_reference_temps_c.as_slice());
            let bodies = report_bodies(input);
            reference_rows(&mut out, &effective_reference_temps(*reference_temp_c, reported, &bodies), bodies.len() > 1);
            out.push_str("</table>\n");
        }
        if let WireAnalysisType::TransientThermal { end_time_s, dt_s, initial_temp_c, theta } = &study.analysis {
            out.push_str("<h2>Transient settings</h2>\n<table id=\"transient-settings\">\n");
            row(&mut out, "End time", &seconds(*end_time_s));
            row(&mut out, "Time step", &seconds(*dt_s));
            row(&mut out, "Initial temperature", &celsius(*initial_temp_c));
            row(&mut out, "Time integration θ", &theta_label(*theta));
            out.push_str("</table>\n");
        }
    }
    if is_cfd {
        cfd_setup(&mut out, input);
    } else if is_drop {
        drop_setup(&mut out, input);
    } else if is_psd {
        psd_setup(&mut out, input);
    } else if !pure_thermal {
        mechanical_setup(&mut out, input, modal.is_some() && !is_harmonic, buckling.is_some() && !is_harmonic);
    }
    if let WireAnalysisType::Modal { modes, min_hz, max_hz } = &study.analysis {
        out.push_str("<h2>Modal settings</h2>\n<table>\n");
        row(&mut out, "Modes requested", &modes.to_string());
        row(&mut out, "Lowest frequency of interest", &min_hz.map_or_else(|| "—".to_owned(), |f| format!("{} Hz", fmt_sig(f))));
        row(&mut out, "Highest frequency of interest", &max_hz.map_or_else(|| "—".to_owned(), |f| format!("{} Hz", fmt_sig(f))));
        out.push_str("</table>\n");
    }
    if let WireAnalysisType::NonlinearStatic { nonlinear_geometry, initial_increment, max_increments, line_search, arc_length, preload_loads } =
        &study.analysis
    {
        out.push_str("<h2>Nonlinear settings</h2>\n<table id=\"nonlinear-settings\">\n");
        row(&mut out, "Large deformation", if *nonlinear_geometry { "On (total Lagrangian)" } else { "Off (small displacement)" });
        row(&mut out, "First load increment", &format!("{}% of the load", fmt_sig(initial_increment * 100.0)));
        row(&mut out, "Most increments", &max_increments.to_string());
        row(&mut out, "Line search", if *line_search { "On" } else { "Off" });
        match arc_length {
            Some(arc) => row(
                &mut out,
                "Load control",
                &format!(
                    "Arc-length (Riks), {} constraint, stops at λ = {}",
                    if arc.spherical { "spherical" } else { "cylindrical" },
                    fmt_sig(arc.max_load_factor)
                ),
            ),
            None => row(&mut out, "Load control", "Load increments (Newton–Raphson)"),
        }
        if !preload_loads.is_empty() {
            row(&mut out, "Bolt preload loads", &preload_loads.join(", "));
            row(&mut out, "Preload sequence", "Preloads ramp 0 → 100% over λ 0 → 0.5, then hold while the service loads ramp over λ 0.5 → 1");
        }
        out.push_str("</table>\n");
    }
    if !study.contacts.is_empty() {
        contact_setup(&mut out, input);
    }
    if let WireAnalysisType::Harmonic { start_hz, stop_hz, points, damping_ratio, log_spacing } = &study.analysis {
        out.push_str("<h2>Harmonic settings</h2>\n<table id=\"harmonic-settings\">\n");
        row(&mut out, "Frequency range", &format!("{} – {} Hz", fmt_sig(*start_hz), fmt_sig(*stop_hz)));
        row(&mut out, "Frequencies", &points.to_string());
        row(&mut out, "Spacing", if *log_spacing { "Logarithmic" } else { "Linear" });
        row(&mut out, "Damping ratio ζ", &pct(*damping_ratio));
        out.push_str("</table>\n");
    }
    if let WireAnalysisType::TopologyOpt {
        volume_fraction,
        penalty,
        filter_radius_m,
        max_iterations,
        preserve_bc_regions,
        symmetry_plane,
        crisp_edges,
        min_member_thickness_m,
    } = &study.analysis
    {
        out.push_str("<h2>Topology settings</h2>\n<table id=\"topology-settings\">\n");
        row(&mut out, "Target volume fraction", &pct(*volume_fraction));
        row(&mut out, "SIMP penalization p", &fmt_sig(*penalty));
        row(&mut out, "Filter radius", &if *filter_radius_m > 0.0 { mm(*filter_radius_m) } else { "Automatic (1.8 × mean edge length)".to_owned() });
        row(&mut out, "Most iterations", &max_iterations.to_string());
        row(
            &mut out,
            "Support and load regions",
            if *preserve_bc_regions { "Kept solid (elements on support and load faces are never removed)" } else { "Free to optimize" },
        );
        row(&mut out, "Mirror symmetry", &symmetry_plane.map_or_else(|| "None".to_owned(), |axis| symmetry_label(axis).to_owned()));
        row(&mut out, "Crisp edges", if *crisp_edges { "On (solid/void edges sharpened by projection)" } else { "Off (grey-edged result)" });
        row(&mut out, "Member thickness to aim for", &if *min_member_thickness_m > 0.0 { mm(*min_member_thickness_m) } else { "None".to_owned() });
        out.push_str("</table>\n");
        out.push_str(
            "<p class=\"sub\" id=\"topology-settings-note\">Kept support and load regions keep the part attached where it is held and \
             loaded; a symmetry plane mirrors the layout through the part's centre so the result is symmetric about it.</p>\n",
        );
    }
    if let WireAnalysisType::Buckle { modes, shift } = &study.analysis {
        out.push_str("<h2>Buckling settings</h2>\n<table>\n");
        row(&mut out, "Modes requested", &modes.to_string());
        row(&mut out, "Load-factor shift", &shift.map_or_else(|| "—".to_owned(), fmt_sig));
        out.push_str("</table>\n");
    }
    out.push_str("<h2>Mesh settings</h2>\n<table id=\"mesh-settings\">\n");
    if let Some(tol) = meta.curve_tolerance.as_deref().filter(|s| !s.trim().is_empty()) {
        row(&mut out, "Geometry curve tolerance", tol);
    }
    let fine_level = input.convergence.and_then(|c| c.levels.last());
    let med_level = input.convergence.and_then(|c| {
        c.levels.iter().find(|l| l.label.eq_ignore_ascii_case("Medium")).or_else(|| c.levels.len().checked_sub(2).and_then(|i| c.levels.get(i)))
    });
    let fine_scale = match (fine_level, med_level) {
        (Some(f), Some(m)) if f.target_size_m.is_finite() && f.target_size_m > 0.0 && m.target_size_m.is_finite() && m.target_size_m > 0.0 => {
            Some(f.target_size_m / m.target_size_m)
        }
        (Some(_), _) => crate::converge::LEVELS.last().map(|(_, factor)| *factor),
        _ => None,
    };
    if let Some(fine) = fine_level {
        let base_desc = study
            .mesh
            .target_size_m
            .map_or_else(|| med_level.map_or_else(|| "Automatic".to_owned(), |m| format!("{} (automatic base)", mm(m.target_size_m))), mm);
        row(&mut out, "Target element size (effective Fine mesh)", &format!("{} (base/Medium: {base_desc})", mm(fine.target_size_m)));
    } else {
        row(&mut out, "Target element size", &study.mesh.target_size_m.map_or_else(|| "Automatic".to_owned(), mm));
    }
    if has_any_shell(study) {
        row(&mut out, "Element family", &element_family_label(study));
    } else {
        row(&mut out, "Element order", if study.mesh.quadratic { "Quadratic (Tet10)" } else { "Linear (Tet4)" });
    }
    row(&mut out, "Element cap", &study.mesh.max_tets.to_string());
    if let Some(layers) = study.mesh.layers_through_thickness {
        row(&mut out, "Layers through thickness", &fmt_sig(layers));
    }
    for local in &study.mesh.local_sizes {
        let faces = local_size_faces(input, local, None);
        let size_desc = match fine_scale {
            Some(scale) => format!("{} (Fine; base {})", mm(local.target_size_m * scale), mm(local.target_size_m)),
            None => mm(local.target_size_m),
        };
        row(&mut out, &format!("Local size “{}”", local.name), &format!("{size_desc} on {faces}"));
    }
    if let Some(shell) = &study.shell {
        row(&mut out, "Thin-wall shell", &shell_label(shell));
    }
    for (index, body) in study.bodies.iter().enumerate() {
        let bname = input.completed.bodies.get(index).cloned().unwrap_or_else(|| crate::assembly::study_body_label(study, index));
        if let Some(bmesh) = &body.mesh {
            let target_desc = match (bmesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0), fine_scale) {
                (Some(h), Some(scale)) => format!("{} (Fine; base {})", mm(h * scale), mm(h)),
                (Some(h), None) => mm(h),
                (None, _) => "Automatic".to_owned(),
            };
            let order_desc = if body.shell.is_some() {
                "Shell (Tri3)"
            } else if bmesh.quadratic {
                "Quadratic (Tet10)"
            } else {
                "Linear (Tet4)"
            };
            let mut parts = vec![format!("target {target_desc}"), order_desc.to_owned()];
            if let Some(layers) = bmesh.layers_through_thickness {
                parts.push(format!("{} layers through thickness", fmt_sig(layers)));
            }
            row(&mut out, &format!("Mesh override ({bname})"), &parts.join(", "));
            for local in &bmesh.local_sizes {
                let faces = local_size_faces(input, local, Some(index));
                let size_desc = match fine_scale {
                    Some(scale) => format!("{} (Fine; base {})", mm(local.target_size_m * scale), mm(local.target_size_m)),
                    None => mm(local.target_size_m),
                };
                row(&mut out, &format!("Local size “{}” ({bname})", local.name), &format!("{size_desc} on {faces}"));
            }
        }
        if let Some(shell) = &body.shell {
            row(&mut out, &format!("Thin-wall shell ({bname})"), &shell_label(shell));
        }
    }
    out.push_str("</table>\n");

    // Keep earlier warnings even when the reported Fine solution is clean. Drop tests already
    // have a separate table for every combination of mesh and time step.
    let levels = input.convergence.filter(|c| c.impact.is_none()).map_or(&[][..], |c| c.levels.as_slice());
    let mut warnings: Vec<&String> = Vec::new();
    for w in done.inferred_face_warnings.iter().chain(&sum.warnings).chain(levels.iter().flat_map(|l| &l.warnings)) {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
    }
    let _ = writeln!(out, "<h2>Warnings ({})</h2>", warnings.len());
    if warnings.is_empty() {
        out.push_str("<p class=\"sub\">None.</p>\n");
    } else {
        out.push_str("<ul>\n");
        for w in warnings {
            let affected = levels.iter().filter(|l| l.warnings.contains(w)).map(|l| html_escape(&l.label)).collect::<Vec<_>>();
            if affected.is_empty() {
                let _ = writeln!(out, "<li>{}</li>", html_escape(w));
            } else {
                let _ = writeln!(out, "<li><strong>{}</strong> · {}</li>", affected.join(", "), html_escape(w));
            }
        }
        out.push_str("</ul>\n");
    }
    if !sum.notes.is_empty() {
        let _ = writeln!(out, "<h2>Notes ({})</h2>\n<ul>", sum.notes.len());
        for note in &sum.notes {
            let _ = writeln!(out, "<li>{}</li>", html_escape(note));
        }
        out.push_str("</ul>\n");
    }

    // Screenshot.
    if let Some(png) = input.screenshot_png.filter(|b| b.starts_with(&PNG_MAGIC) && b.len() <= MAX_SCREENSHOT_BYTES) {
        out.push_str("<h2>View</h2>\n");
        let _ = writeln!(out, "<img class=\"shot\" alt=\"Result view\" src=\"data:image/png;base64,{}\">", base64_encode(png));
    }

    // Reproducibility.
    out.push_str("<h2>Reproducibility</h2>\n<table id=\"reproducibility\">\n");
    row(&mut out, "SolidCraft version", input.solidcraft_version);
    row(&mut out, "Wire protocol", &PROTOCOL_VERSION.to_string());
    if let Some(info) = input.worker_info {
        row(&mut out, "fea-worker version", &info.worker_version);
        row(&mut out, "fea-worker git revision", &info.worker_git_rev);
        row(&mut out, "fieldcraft revision", &info.fieldcraft_rev);
    }
    row(&mut out, "Worker fingerprint", if sum.worker_fingerprint.is_empty() { "—" } else { &sum.worker_fingerprint });
    if let Some(tol) = meta.curve_tolerance.as_deref().filter(|s| !s.trim().is_empty()) {
        row(&mut out, "Geometry curve tolerance", tol);
    }
    row(&mut out, "Job id", &sum.job_id);
    row(&mut out, "Geometry hash", &done.staleness.geometry_hash);
    row(&mut out, "Mesh hash", &done.staleness.mesh_hash);
    row(&mut out, "Stiffness hash", &done.staleness.stiffness_hash);
    if let Some(convergence) = input.convergence {
        let level = if convergence.impact.is_some() { "Fine mesh, smallest time-step fraction" } else { "Fine (mesh convergence study)" };
        row(&mut out, "Headline solve level", level);
        row(&mut out, "Solve hash (Fine headline)", &done.staleness.solve_hash);
        // The first Medium run uses the authored time step. The Medium level
        // records the smallest step, which is a different solve.
        let impact_base = convergence.impact.as_ref().and_then(|impact| impact.runs.iter().find(|r| r.mesh_label == "Medium"));
        let base_hash = meta
            .base_solve_hash
            .as_deref()
            .or_else(|| impact_base.map(|run| run.solve_hash.as_str()))
            .or_else(|| med_level.map(|l| l.solve_hash.as_str()));
        if let Some(hash) = base_hash {
            row(&mut out, "Base / Medium solve hash", hash);
            if let Some(run) = impact_base.filter(|run| run.solve_hash == hash) {
                row(&mut out, "Base / Medium time-step fraction", &fmt_sig(run.dt_scale));
            }
        }
    } else {
        row(&mut out, "Solve hash", &done.staleness.solve_hash);
        if let Some(base_hash) = meta.base_solve_hash.as_deref().filter(|h| *h != done.staleness.solve_hash) {
            row(&mut out, "Requested solve hash", base_hash);
        }
    }
    row(&mut out, "Result source", if done.cached { "Cache" } else { "Fresh solve" });
    out.push_str("</table>\n");
    out.push_str(if is_cfd {
        "<footer>Generated by SolidCraft FEA. Incompressible flow on a Cartesian grid with a staircase (voxel) \
         body. Check grid refinement, convergence and the Reynolds number range before relying on these \
         forces and temperatures.</footer>\n</main>\n</body>\n</html>\n"
    } else if is_drop {
        "<footer>Generated by SolidCraft FEA. Explicit central-difference dynamics onto a rigid floor with penalty contact: \
         check the energy balance, the time step and the mesh before relying on these peaks.</footer>\n</main>\n</body>\n</html>\n"
    } else if is_psd {
        "<footer>Generated by SolidCraft FEA. Linear random vibration by modal superposition with constant modal damping \
         (Gaussian response, 3σ = 3 × RMS): check the modes included and the damping ratio before relying on these \
         numbers.</footer>\n</main>\n</body>\n</html>\n"
    } else if is_topology {
        "<footer>Generated by SolidCraft FEA. SIMP topology optimization (optimality criteria, filtered sensitivities): the \
         layout is a concept for the load path, not a checked design. Model the part it suggests and verify it with a Static \
         study before relying on it.</footer>\n</main>\n</body>\n</html>\n"
    } else if is_transient {
        "<footer>Generated by SolidCraft FEA. Transient conduction with constant material properties and fixed time steps \
         (θ-method): check the assumptions and the time step before relying on these numbers.</footer>\n</main>\n</body>\n</html>\n"
    } else if is_harmonic {
        "<footer>Generated by SolidCraft FEA. Linear steady-state harmonic response with constant modal damping: check the \
         assumptions and the damping ratio before relying on these numbers.</footer>\n</main>\n</body>\n</html>\n"
    } else if pure_thermal {
        "<footer>Generated by SolidCraft FEA. Steady-state conduction with constant material properties: check the assumptions \
         before relying on these numbers.</footer>\n</main>\n</body>\n</html>\n"
    } else if nonlinear.is_some() {
        "<footer>Generated by SolidCraft FEA. Incremental nonlinear static analysis (large deformation, bilinear plasticity, \
         penalty contact): check the assumptions and convergence before relying on these numbers.</footer>\n</main>\n</body>\n</html>\n"
    } else {
        "<footer>Generated by SolidCraft FEA. Linear elastic, small-displacement analysis: check the assumptions before \
         relying on these numbers.</footer>\n</main>\n</body>\n</html>\n"
    });
    out
}

/// A thin-wall shell idealization: `Shell t = 2 mm`, with its offset and picked faces.
fn shell_label(shell: &fx_fea_types::WireShellSection) -> String {
    let mut text = format!("Shell t = {}", mm(shell.thickness_m));
    if shell.offset != 0.0 {
        let _ = write!(text, ", offset {} t", fmt_sig(shell.offset));
    }
    if !shell.face_names.is_empty() {
        let _ = write!(text, " on {}", shell.face_names.join(", "));
    }
    text
}

/// The worker caps `min_life_cycles` at this many cycles for display; only its `infinite_life`
/// flag says a life is infinite (a finite life may sit at the cap).
pub const INFINITE_LIFE_CYCLES: f64 = 1e9;

/// Low-cycle anchor of the Basquin stress-life (S–N) curve (cycles): at or below this count the
/// solver caps allowable alternating stress at `0.9 S_ut` and drops predicted life discontinuously
/// to `1` cycle at `σ_eq ≥ 0.9 S_ut`.
const FATIGUE_LOW_CYCLE_ANCHOR: f64 = 1e3;

fn mean_stress_label(m: WireMeanStressCorrection) -> &'static str {
    match m {
        WireMeanStressCorrection::None => "None",
        WireMeanStressCorrection::Goodman => "Goodman",
        WireMeanStressCorrection::Gerber => "Gerber",
        WireMeanStressCorrection::Soderberg => "Soderberg",
        WireMeanStressCorrection::SmithWatsonTopper => "Smith–Watson–Topper",
    }
}

/// Cycles to failure: `Infinite (≥10⁹)` when the worker says so (`infinite`), longer than the cycles the
/// strength is known at for a material without an endurance limit, at least the
/// [`INFINITE_LIFE_CYCLES`] display cap for a finite life at it, else the cycles.
fn cycles_label(f: &WireFatigueSummary, cycles: f64, infinite: bool) -> String {
    if f.longer_than(cycles) {
        format!("Longer than {} cycles", fmt_sig(cycles))
    } else if infinite {
        "Infinite (≥10⁹)".to_owned()
    } else if !cycles.is_finite() {
        "Unknown".to_owned()
    } else if cycles >= INFINITE_LIFE_CYCLES {
        format!("≥{} cycles", fmt_sig(INFINITE_LIFE_CYCLES))
    } else {
        format!("{} cycles", fmt_sig(cycles))
    }
}

/// The row label of the safety factor against `S_e`, which is not a margin on infinite life for a
/// material without an endurance limit.
fn endurance_label(f: &WireFatigueSummary) -> String {
    f.life_beyond_cycles.map_or_else(|| "Infinite-life endurance SF".to_owned(), |n| format!("Safety factor against S_e (at {} cycles)", fmt_sig(n)))
}

/// The most damaged point: where it is, its cycle, and how far its life moves with the stress.
fn governing_rows(out: &mut String, f: &WireFatigueSummary, g: &WireFatigueGoverning) {
    let life = |cycles: f64| cycles_label(f, cycles, cycles == INFINITE_LIFE_CYCLES);
    let [x, y, z] = g.position_m.map(|v| fmt_sig(v * 1e3));
    row(out, "Most damaged point", &format!("({x}, {y}, {z}) mm"));
    let mean = if g.mean_trace_pa < 0.0 && g.mean_pa <= 0.0 { "compressive (no credit taken)".to_owned() } else { mpa(g.mean_pa) };
    row(out, "Stress there", &format!("amplitude {}, tensile mean {mean}, equivalent {}", mpa(g.amplitude_pa), mpa(g.equivalent_pa)));
    row(out, "Life if the stress is 10% higher", &life(g.life_at_110_percent_cycles));
    if let Some(cycles) = g.unaveraged_life_cycles {
        row(out, "Life from the highest single element", &life(cycles));
    }
    if let Some(cycles) = g.yield_relaxed_life_cycles {
        row(out, "Estimate if only a small zone yields", &life(cycles));
    }
}

/// The life with the allowance for small notches, which decides nothing.
fn notch_row(out: &mut String, f: &WireFatigueSummary, e: &WireFatigueNotchEstimate) {
    let life = cycles_label(f, e.life_cycles, e.life_cycles == INFINITE_LIFE_CYCLES);
    let radius = e.notch_radius_m.map(|r| format!(", notch radius {} mm", fmt_sig(r * 1e3))).unwrap_or_default();
    row(
        out,
        "Estimate with an allowance for small notches",
        &format!(
            "{life}, with {} of the stress at the most damaged point{radius}. Not a safe life, and not used for the verdict",
            fmt_sig(e.stress_factor)
        ),
    );
}

/// What lowers the curve to a design curve, and how far the share of surviving parts can be relied on.
fn scatter_label(s: &WireFatigueScatter, measured: bool) -> String {
    let (share, sd) = (fmt_sig(s.survival_percent), fmt_sig(s.log_life_sd));
    if !measured {
        return format!(
            "Lowered for a standard deviation of {sd} in log10(life) and a survival setting of {share}%. The curve is assumed, so no share of \
             surviving parts holds"
        );
    }
    let basis = match s.tests {
        Some(n) => format!("with 95% confidence from {n} tests spread evenly over the tested stresses, and inside those only"),
        None => "only if the curve were exactly known. No number of tests was given, which is the least safe setting".to_owned(),
    };
    format!("{share}% of parts survive, for a standard deviation of {sd} in log10(life), {basis}")
}

fn surface_label<'a>(cfg: &WireFatigueConfig, materials: impl IntoIterator<Item = &'a WireMaterial>) -> String {
    let how = match cfg.surface {
        None => return "Not said: S_e is used as entered".into(),
        Some(FatigueSurface::Polished) => return "Polished, or already allowed for in S_e: S_e is used as entered".into(),
        Some(FatigueSurface::Ground) => "Ground",
        Some(FatigueSurface::Machined) => "Machined or cold-drawn",
        Some(FatigueSurface::HotRolled) => "Hot-rolled",
        Some(FatigueSurface::Forged) => "Forged",
    };
    let used = used_se(cfg);
    if cfg.sn_curve.is_empty() {
        let (end, cycles) = curve_end(cfg, materials);
        let falls_on = if end < used { format!(". The curve falls on to {} at {} cycles", mpa(end), fmt_sig(cycles)) } else { String::new() };
        format!("{how}: S_e = {} is used, {:.2} of the {} entered{falls_on}", mpa(used), used / cfg.endurance_pa, mpa(cfg.endurance_pa))
    } else {
        format!("{how}: the measured curve and S_e are used as entered")
    }
}

/// Which loads stay constant while the others rise and fall, if the study says so.
fn constant_label(study: &FeaStudy, cfg: &WireFatigueConfig) -> Option<String> {
    let constant = cfg.constant.as_ref()?;
    let names: Vec<String> = stress_sources(study)
        .into_iter()
        .filter(|s| s.stays(constant))
        .map(|s| match s {
            StressSource::Load(name) => name.to_owned(),
            StressSource::Temperature => "temperature change".to_owned(),
            StressSource::Support(name) => format!("movement of {name}"),
        })
        .collect();
    Some(if names.is_empty() { "None: all rise and fall together".to_owned() } else { names.join(", ") })
}

fn fatigue_results(out: &mut String, input: &HtmlReportInput<'_>, f: &WireFatigueSummary, assessment: &SafetyAssessment) {
    const YIELD_TOL: f64 = 1.0 + 1e-6;
    let sf_withheld = !matches!(assessment.status, SafetyStatus::Converged | SafetyStatus::Diagnostic);
    let sum = &input.completed.summary;
    let yielded_bodies: Vec<&str> = f
        .body_results
        .iter()
        .filter(|b| b.yield_pa.is_some_and(|y| y.is_finite() && y > 0.0 && b.max_von_mises_pa.is_finite() && b.max_von_mises_pa > y * YIELD_TOL))
        .map(|b| b.body_name.as_str())
        .collect();
    let single_yield_exceeded = f.body_results.is_empty()
        && (input
            .material
            .yield_pa
            .is_some_and(|y| y.is_finite() && y > 0.0 && sum.max_von_mises_pa.is_finite() && sum.max_von_mises_pa > y * YIELD_TOL)
            || (sum.body_summaries.is_empty() && sum.min_safety_factor.is_some_and(|sf| sf.is_finite() && sf > 0.0 && sf < 1.0 - 1e-6)));
    let yield_exceeded = !yielded_bodies.is_empty() || single_yield_exceeded || f.cycle.is_some_and(|c| c.exceeds_yield);
    let unverified_cycle = crate::fatigue_review_warning(sum, input.study.fatigue.as_ref()).is_some();
    let at_endurance_limit = crate::fatigue_at_endurance_limit(f);
    let damage_exceeded = f.max_damage > 1.0 && !crate::fatigue_failure_is_roundoff(f);
    let endurance_mismatch_bodies: Vec<(&str, f64)> = match input.study.fatigue.as_ref() {
        Some(cfg) if used_se(cfg).is_finite() && used_se(cfg) > 0.0 && !f.body_results.is_empty() => f
            .body_results
            .iter()
            .filter_map(|b| {
                let y = b.yield_pa.filter(|y| y.is_finite() && *y > 0.0)?;
                let stressed = !b.max_von_mises_pa.is_finite() || b.max_von_mises_pa > 0.0;
                (stressed && used_se(cfg) > y * YIELD_TOL).then_some((b.body_name.as_str(), y))
            })
            .collect(),
        _ => Vec::new(),
    };

    if sf_withheld {
        let _ = writeln!(
            out,
            "<div class=\"banner withheld\" id=\"fatigue-summary\"><strong>Fatigue verdict {}</strong>{}</div>",
            withheld_label(assessment.status),
            html_escape(&assessment.reason)
        );
        if f.max_damage.is_finite() && damage_exceeded {
            out.push_str("<p class=\"sub warn\">The diagnostic estimate of fatigue damage already exceeds 1.</p>\n");
        }
    } else if f.cycle.is_some_and(|c| c.reaches_ultimate) {
        out.push_str("<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Ultimate strength reached during the cycle</strong> The part may break on the first cycle. The elastic fatigue estimate is unreliable.</div>\n");
    } else if yield_exceeded {
        let where_text = if !yielded_bodies.is_empty() { format!("on {}", yielded_bodies.join(", ")) } else { "on the part".to_owned() };
        let detail = if !f.max_damage.is_finite() || damage_exceeded {
            format!(
                "Damage exceeds 1 before the design life of {} cycles, and peak stress exceeds static yield ({where_text}): \
                 high-cycle elastic S–N predictions do not apply above yield.",
                fmt_sig(f.design_cycles)
            )
        } else {
            format!(
                "Peak stress exceeds static yield ({where_text}), so high-cycle elastic S–N predictions for the design life of {} cycles \
                 do not qualify this part: verify static yield margins, shared S–N strength compatibility, or plastic/strain-life behaviour.",
                fmt_sig(f.design_cycles)
            )
        };
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Shortest life {} (static yield exceeded — S–N verdict unreliable)</strong> {}</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            html_escape(&detail)
        );
    } else if !f.max_damage.is_finite() {
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Shortest life {}</strong> Fatigue damage could not be evaluated for the design life of {} cycles.</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            fmt_sig(f.design_cycles)
        );
    } else if damage_exceeded && !at_endurance_limit {
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Shortest life {}</strong> Damage exceeds 1: the part is expected to fail before the design life of {} cycles.</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            fmt_sig(f.design_cycles)
        );
    } else if !endurance_mismatch_bodies.is_empty() {
        let names: Vec<&str> = endurance_mismatch_bodies.iter().map(|(n, _)| *n).collect();
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Shortest life {} (shared S–N curve exceeds body yield strength)</strong> \
             The shared S–N endurance limit exceeds the material yield strength of {}, so fatigue margins for the design life of {} cycles \
             may overstate life on weaker bodies.</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            html_escape(&names.join(", ")),
            fmt_sig(f.design_cycles)
        );
    } else if at_endurance_limit {
        let sides = if f.life_beyond_cycles.is_some() { "a finite life and one past the cycles S_e is known at" } else { "finite and infinite life" };
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Fatigue at the endurance limit</strong> \
             Roundoff can switch the prediction between {sides}. Verify the stress and endurance limit before assessing design life.</div>",
        );
    } else if unverified_cycle {
        let reason = if f.cycle.is_none() {
            "Solve again to check both ends of the load cycle."
        } else {
            "Resolve the warnings about the material, stress or load cycle before assessing design life."
        };
        let _ = writeln!(out, "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Diagnostic fatigue estimate</strong> {reason}</div>");
    } else if assessment.status == SafetyStatus::Diagnostic {
        out.push_str("<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Diagnostic fatigue estimate</strong> Verify stress convergence before assessing design life.</div>\n");
    } else if f.longer_than(f.min_life_cycles) && f.design_cycles > f.min_life_cycles {
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"fatigue-summary\"><strong>Shortest life {}</strong> The strength is known no further, so the design life of {} cycles is not shown to be reached.</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            fmt_sig(f.design_cycles)
        );
    } else {
        let _ = writeln!(
            out,
            "<div class=\"banner ok\" id=\"fatigue-summary\"><strong>Shortest life {}</strong> The part reaches the design life of {} cycles.{}</div>",
            html_escape(&cycles_label(f, f.min_life_cycles, f.infinite_life)),
            fmt_sig(f.design_cycles),
            if sum.notes.iter().any(|n| n == WELD_NOTE) { " This is for the plain metal: welds usually fail far sooner." } else { "" }
        );
    }

    out.push_str("<h2>Fatigue (S–N) Life Results</h2>\n<table id=\"fatigue-results\">\n");
    if assessment.status == SafetyStatus::Diagnostic {
        row(out, "Fatigue results", "Diagnostic only. Stress convergence has not been verified.");
    }
    if !sf_withheld && at_endurance_limit {
        let note = if damage_exceeded {
            "Diagnostic only. Calculated damage exceeds 1 on the finite-life branch."
        } else {
            "Diagnostic only. The endurance safety factor is numerically indistinguishable from 1."
        };
        row(out, "Life and damage", note);
    }
    if let Some(cycle) = f.cycle {
        row(out, "Peak von Mises stress across both cycle endpoints", &mpa(cycle.max_von_mises_pa));
    }
    row(out, "Load ratio R", &fmt_sig(f.load_ratio));
    row(out, "Mean stress correction", mean_stress_label(f.mean_stress));
    if let Some(cfg) = input.study.fatigue.as_ref() {
        let curve_label = if !f.body_results.is_empty() { "S–N strength curve (shared across all bodies)" } else { "S–N strength curve" };
        row(out, curve_label, &format!("S_ut = {}, S_e = {} at {} cycles", mpa(cfg.ultimate_pa), mpa(used_se(cfg)), fmt_sig(cfg.endurance_cycles)));
        row(out, "Surface", &surface_label(cfg, report_bodies(input).iter().map(|(_, m)| *m)));
        if let Some(constant) = constant_label(input.study, cfg) {
            row(out, "Loads that stay constant", &constant);
        }
        let source = match (cfg.sn_curve.first(), cfg.sn_curve.last()) {
            (Some(first), Some(last)) => format!(
                "Measured, {} points: {} at {} cycles to {} at {} cycles",
                cfg.sn_curve.len(),
                mpa(first.amplitude_pa),
                fmt_sig(first.cycles),
                mpa(last.amplitude_pa),
                fmt_sig(last.cycles)
            ),
            _ => "Assumed from S_ut and S_e, not measured".to_owned(),
        };
        row(out, "Source of the curve", &source);
        if let Some(scatter) = &cfg.scatter {
            row(out, "Design curve", &scatter_label(scatter, !cfg.sn_curve.is_empty()));
        }
    }
    if sf_withheld {
        row(out, "Min Life Cycles", withheld_label(assessment.status));
        row(out, "Design life", &format!("{} cycles", fmt_sig(f.design_cycles)));
        row(out, "Max Damage D", withheld_label(assessment.status));
        row(out, &format!("Safety factor (at {} cycles)", fmt_sig(f.design_cycles)), withheld_label(assessment.status));
        if f.endurance_safety_factor.is_some_and(|v| v.is_finite()) {
            row(out, &endurance_label(f), withheld_label(assessment.status));
        }
    } else {
        let shortest = if f.median_life_cycles.is_some() { "Min Life Cycles (design curve)" } else { "Min Life Cycles" };
        row(out, shortest, &cycles_label(f, f.min_life_cycles, f.infinite_life));
        if let Some(cycles) = f.median_life_cycles {
            row(out, "Min Life Cycles (median curve)", &cycles_label(f, cycles, cycles == INFINITE_LIFE_CYCLES));
        }
        row(out, "Design life", &format!("{} cycles", fmt_sig(f.design_cycles)));
        row(out, "Max Damage D", &fmt_sig(f.max_damage));
        row(out, &format!("Safety factor (at {} cycles)", fmt_sig(f.design_cycles)), &fmt_sig(f.min_fatigue_sf));
        if let Some(endurance_sf) = f.endurance_safety_factor.filter(|v| v.is_finite()) {
            row(out, &endurance_label(f), &fmt_sig(endurance_sf));
        }
        if let Some(g) = &f.governing {
            governing_rows(out, f, g);
        }
        if let Some(e) = &f.notch_estimate {
            notch_row(out, f, e);
        }
    }
    out.push_str("</table>\n");
    if sf_withheld {
        out.push_str(
            "<p class=\"sub\" id=\"fatigue-withheld-note\">Fatigue life, damage and safety factors are withheld because they derive from \
             unverified stress results.</p>\n",
        );
    }
    if !endurance_mismatch_bodies.is_empty()
        && let Some(cfg) = input.study.fatigue.as_ref()
    {
        let parts: Vec<String> = endurance_mismatch_bodies.iter().map(|(name, y)| format!("{name} (yield {})", mpa(*y))).collect();
        let _ = writeln!(
            out,
            "<p class=\"sub warn\" id=\"fatigue-curve-mismatch\">Shared S–N curve mismatch: the study&#39;s shared endurance limit ({}) \
             exceeds the material yield strength of {}. Because every body is evaluated against the same shared S_ut and S_e, weaker \
             bodies can show zero damage even near or above static yield; evaluate weaker materials in separate studies with their own \
             S–N curve.</p>",
            html_escape(&mpa(used_se(cfg))),
            html_escape(&parts.join(", "))
        );
    }
    let low_cycle = (f.design_cycles.is_finite() && f.design_cycles <= FATIGUE_LOW_CYCLE_ANCHOR)
        || (!sf_withheld && !f.infinite_life && f.min_life_cycles.is_finite() && f.min_life_cycles <= FATIGUE_LOW_CYCLE_ANCHOR);
    if low_cycle && input.study.fatigue.as_ref().is_none_or(|cfg| cfg.sn_curve.is_empty()) {
        out.push_str(
            "<p class=\"sub\" id=\"fatigue-low-cycle-note\">Low-cycle regime (≤ 10³ cycles): this Basquin stress-life model caps allowable \
             alternating stress at 0.9 S_ut and drops predicted life discontinuously to 1 cycle at σ_eq ≥ 0.9 S_ut. Treat lives near or \
             below 10³ cycles as outside high-cycle S–N scope and evaluate static yielding or plastic strain-life fatigue separately.</p>\n",
        );
    }
    if !f.body_results.is_empty() {
        out.push_str(
            "<h3>Per-body fatigue breakdown</h3>\n<table class=\"grid num\" id=\"fatigue-body-table\"><tr><th>Body</th><th>Peak Stress</th>\
             <th>Stress Amp.</th><th>Body Yield / Shared UTS</th><th>Min Life</th><th>Max Damage</th><th>Design-life SF</th><th>Endurance SF</th></tr>\n",
        );
        for b in &f.body_results {
            let yield_uts = format!(
                "{} / {}",
                b.yield_pa.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), mpa),
                b.uts_pa.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), mpa)
            );
            let (life_cell, damage_cell, sf_cell, end_sf_cell) = if sf_withheld {
                let end = if b.endurance_safety_factor.is_some_and(|v| v.is_finite()) {
                    body_withheld_label(assessment.status).to_owned()
                } else {
                    "—".to_owned()
                };
                (
                    body_withheld_label(assessment.status).to_owned(),
                    body_withheld_label(assessment.status).to_owned(),
                    body_withheld_label(assessment.status).to_owned(),
                    end,
                )
            } else {
                let body_infinite =
                    b.max_damage.is_finite() && b.max_damage == 0.0 && b.min_cycles.is_finite() && b.min_cycles >= INFINITE_LIFE_CYCLES;
                let end = b.endurance_safety_factor.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_sig);
                (cycles_label(f, b.min_cycles, body_infinite), fmt_sig(b.max_damage), fmt_sig(b.min_safety_factor), end)
            };
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&b.body_name),
                mpa(b.max_von_mises_pa),
                mpa(b.max_stress_amplitude_pa),
                html_escape(&yield_uts),
                html_escape(&life_cell),
                html_escape(&damage_cell),
                html_escape(&sf_cell),
                html_escape(&end_sf_cell),
            );
        }
        out.push_str("</table>\n");
        if sf_withheld {
            out.push_str(
                "<p class=\"sub\" id=\"fatigue-body-withheld-note\">Per-body fatigue life, damage and safety factors are withheld because \
                 the underlying stress results are unverified. Peak stress and stress amplitude are diagnostic estimates only.</p>\n",
            );
        }
        out.push_str(
            "<p class=\"sub\" id=\"fatigue-shared-curve-note\">Multi-body S–N scope: each body uses its own material yield strength (for \
             Soderberg mean-stress correction and static yield checks), while the S–N strength curve (ultimate strength, endurance limit \
             and endurance cycles) is shared from the study&#39;s fatigue settings across all bodies.</p>\n",
        );
    }
    if let Some(cfg) = input.study.fatigue.as_ref().filter(|cfg| !cfg.sn_curve.is_empty()) {
        let meaning = match &cfg.scatter {
            Some(scatter) => format!(
                "The design curve allows for the scatter between specimens only, not for errors in the load, the stress or the curve itself{}. \
                 Its endurance limit rests on the usual scatter of steels (8% standard deviation) at least, not on tests of it.",
                if scatter.tests.is_some() { ", and its confidence does not hold outside the tested stresses" } else { "" }
            ),
            None => "The life is a typical one: about half of all parts fail before a curve drawn through the middle of test results.".to_owned(),
        };
        let _ = writeln!(
            out,
            "<p class=\"sub\" id=\"fatigue-model-limits\">Model scope: high-cycle stress-life on a measured curve, using elastic stresses. \
             {meaning} It does not model static yielding or low-cycle plastic fatigue: verify static yield margins separately.</p>"
        );
        return;
    }
    out.push_str(
        "<p class=\"sub\" id=\"fatigue-model-limits\">Model scope: high-cycle stress-life (Basquin S–N anchored at 10³ cycles / 0.9 S_ut \
         to the endurance limit) using elastic stresses. It does not model static yielding or low-cycle plastic fatigue (N ≤ 10³ cycles, \
         where σ_eq ≥ 0.9 S_ut cuts off discontinuously to 1 cycle): verify static yield margins separately.</p>\n",
    );
}

/// Where a body's stress-free temperature in a thermal-stress study comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceSource {
    /// The body's material sets its own `reference_temp_c`.
    Material,
    /// The study's reference temperature, the fallback for a material without one.
    Study,
}

impl ReferenceSource {
    /// In words, for a label: `body material` or `study fallback`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            ReferenceSource::Material => "body material",
            ReferenceSource::Study => "study fallback",
        }
    }
}

/// Each body's effective stress-free temperature in a thermal-stress study (°C): the value the
/// worker reports for it (`reported`, [`WireThermalSummary::body_reference_temps_c`], in body
/// order), else what it uses: the body material's own `reference_temp_c`, else the study's
/// `study_reference_c` (the fallback). `bodies` are the bodies' labels and solved-with materials,
/// in order; a reported value past them is labelled `body #k`.
#[must_use]
pub fn effective_reference_temps(
    study_reference_c: f64,
    reported: &[f64],
    bodies: &[(String, &WireMaterial)],
) -> Vec<(String, f64, ReferenceSource)> {
    let count = bodies.len().max(reported.len());
    (0..count)
        .map(|i| {
            let (label, own) = bodies
                .get(i)
                .map_or_else(|| (format!("body #{i}"), None), |(label, m)| (label.clone(), m.reference_temp_c.filter(|t| t.is_finite())));
            let source = if own.is_some() { ReferenceSource::Material } else { ReferenceSource::Study };
            let value = reported.get(i).copied().filter(|t| t.is_finite()).or(own).unwrap_or(study_reference_c);
            (label, value, source)
        })
        .collect()
}

/// The report's bodies with their solved-with materials: a multi-body study's, else the single
/// body's.
fn report_bodies<'a>(input: &'a HtmlReportInput<'_>) -> Vec<(String, &'a WireMaterial)> {
    if input.body_materials.is_empty() {
        vec![(input.completed.body.clone(), input.material)]
    } else {
        input.body_materials.iter().map(|(name, m, _)| (name.clone(), m)).collect()
    }
}

/// One row per body's effective stress-free temperature, labelled with where it comes from.
fn reference_rows(out: &mut String, refs: &[(String, f64, ReferenceSource)], several: bool) {
    for (label, value, source) in refs {
        let what = if several { format!("Stress-free temperature: {label}") } else { "Stress-free temperature".to_owned() };
        row(out, &what, &format!("{} ({})", celsius(*value), source.label()));
    }
}

fn celsius(t: f64) -> String {
    format!("{} °C", fmt_sig(t))
}

fn seconds(t: f64) -> String {
    format!("{} s", fmt_sig(t))
}

fn hz(f: f64) -> String {
    format!("{} Hz", fmt_sig(f))
}

/// θ with the name of its classic scheme.
fn theta_label(theta: f64) -> String {
    if (theta - 0.5).abs() < 1e-12 {
        "0.5 (Crank–Nicolson)".to_owned()
    } else if (theta - 1.0).abs() < 1e-12 {
        "1 (backward Euler)".to_owned()
    } else {
        fmt_sig(theta)
    }
}

/// The Transient Thermal Results section: the time span, steps, the initial and final
/// temperature range and the minimum/maximum temperature against time chart.
/// A transient thermal study's time step as asked (`dt_s`) and as the solver took it: the end
/// time in equal steps (`actual_dt_s`; an older worker that omits it stepped the same way, so it is
/// the end time over the step count), `None` when neither is known.
#[must_use]
pub fn transient_time_steps(tr: &WireTransientThermalSummary) -> (f64, Option<f64>) {
    let even = (tr.step_count > 0).then(|| tr.end_time_s / tr.step_count as f64).filter(|v| v.is_finite() && *v > 0.0);
    (tr.dt_s, tr.actual_dt_s.filter(|v| v.is_finite() && *v > 0.0).or(even))
}

fn transient_results(out: &mut String, study: &FeaStudy, sum: &fx_fea_types::WireResultSummary, tr: &WireTransientThermalSummary) {
    let first = tr.history.first();
    let last = tr.history.last();
    let range = |p: Option<&WireTimeTempPoint>| {
        p.map_or_else(|| "—".to_owned(), |p| format!("{} to {}", celsius(p.min_temperature_c), celsius(p.max_temperature_c)))
    };
    // `min/max_temperature_c` are the end time's; the range over every saved time comes only
    // from workers that report it, and is never claimed otherwise.
    let all_time = tr.overall_min_temperature_c.zip(tr.overall_max_temperature_c);
    let headline = match all_time {
        Some((lo, hi)) => format!(
            "<strong>Temperature {} to {}</strong> over all saved times up to {} ({} to {} at the end time), in {} time steps.",
            celsius(lo),
            celsius(hi),
            seconds(tr.end_time_s),
            celsius(tr.min_temperature_c),
            celsius(tr.max_temperature_c),
            tr.step_count
        ),
        None => format!(
            "<strong>Temperature {} to {} at the end time</strong> ({}, {} time steps).",
            celsius(tr.min_temperature_c),
            celsius(tr.max_temperature_c),
            seconds(tr.end_time_s),
            tr.step_count
        ),
    };
    let _ = writeln!(out, "<div class=\"banner ok\" id=\"transient-summary\">{headline}</div>");
    out.push_str("<h2>Transient Thermal Results</h2>\n<table id=\"transient-results\">\n");
    row(out, "End time", &seconds(tr.end_time_s));
    let (requested, solved) = transient_time_steps(tr);
    row(out, "Time step (requested)", &seconds(requested));
    match solved {
        Some(solved) => row(out, "Time step (solved, equal steps)", &seconds(solved)),
        None => row(out, "Time step (solved, equal steps)", "—"),
    }
    row(out, "Time steps", &tr.step_count.to_string());
    row(out, "Initial temperature", &celsius(tr.initial_temp_c));
    row(out, "Temperature range at the start", &range(first));
    row(out, "Temperature range at the end", &range(last));
    row(out, "Lowest temperature at the end time", &celsius(tr.min_temperature_c));
    row(out, "Highest temperature at the end time", &celsius(tr.max_temperature_c));
    if let Some((lo, hi)) = all_time {
        row(out, "Lowest temperature (all saved times)", &celsius(lo));
        row(out, "Highest temperature (all saved times)", &celsius(hi));
    }
    if let Some(th) = &sum.thermal {
        row(out, "Maximum heat flux (final time)", &heat_flux(th.max_heat_flux_w_m2));
    }
    row(out, "Mesh", &format!("{} nodes, {} elements ({}), {} DOFs", sum.node_count, sum.element_count, mesh_element_tag(study), sum.dof_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if !tr.history.is_empty() {
        out.push_str("<p class=\"sub\">Lowest and highest temperature in the part against time:</p>\n");
        out.push_str(&temperature_time_svg(&tr.history));
    }
}

/// Inline SVG chart of the lowest (blue) and highest (red) temperature in °C (up) against time
/// in seconds (across).
#[must_use]
pub fn temperature_time_svg(history: &[WireTimeTempPoint]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let t_max = history.iter().map(|p| finite(p.time_s).max(0.0)).fold(0.0, f64::max);
    let temps = history.iter().flat_map(|p| [finite(p.min_temperature_c), finite(p.max_temperature_c)]);
    let (lo, hi) = temps.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
    let (lo, hi) = if hi - lo > 1e-9 { (lo, hi) } else { (lo - 0.5, hi + 0.5) };
    let t_span = if t_max > 0.0 { t_max } else { 1.0 };
    let x_at = |t: f64| left + finite(t).clamp(0.0, t_span) / t_span * (w - left - right);
    let y_at = |c: f64| base - (finite(c) - lo) / (hi - lo) * (base - top);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Minimum and maximum temperature against time\" id=\"temperature-time\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} °C</text>", left - 4.0, top + 4.0, fmt_sig(hi));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} °C</text>", left - 4.0, base, fmt_sig(lo));
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} s (time)</text>",
        w - right,
        base + 16.0,
        fmt_sig(t_max)
    );
    for (series, colour, label) in [(true, "#c62828", "max"), (false, "#1565c0", "min")] {
        let pts: Vec<String> = history
            .iter()
            .map(|p| format!("{:.1},{:.1}", x_at(p.time_s), y_at(if series { p.max_temperature_c } else { p.min_temperature_c })))
            .collect();
        let _ = writeln!(svg, "<polyline class=\"t-{label}\" points=\"{}\" fill=\"none\" stroke=\"{colour}\" stroke-width=\"2\"/>", pts.join(" "));
    }
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" fill=\"#c62828\">max</text>", left + 6.0, top + 10.0);
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" fill=\"#1565c0\">min</text>", left + 36.0, top + 10.0);
    svg.push_str("</svg>\n");
    svg
}

/// The Topology Optimization section: target against achieved volume fraction, initial against
/// final compliance with the stiffness gain, iterations and convergence, and the compliance
/// against iteration chart.
fn topology_results(out: &mut String, sum: &fx_fea_types::WireResultSummary, t: &WireTopologySummary) {
    let gain = t.stiffness_gain_pct().map_or_else(|| "—".to_owned(), |g| format!("{}%", fmt_sig(g)));
    let (class, verdict) = if t.converged { ("ok", "Converged") } else { ("warn", "Stopped at the iteration limit") };
    let _ = writeln!(
        out,
        "<div class=\"banner {class}\" id=\"topology-summary\"><strong>{verdict} after {} iteration{}</strong>: {} of the material kept \
         (target {}), stiffness gain {gain}.</div>",
        t.iterations,
        if t.iterations == 1 { "" } else { "s" },
        pct(t.volume_fraction_achieved),
        pct(t.volume_fraction_target)
    );
    out.push_str("<h2>Topology Optimization</h2>\n<table id=\"topology-results\">\n");
    row(out, "Volume fraction (target / achieved)", &format!("{} / {}", pct(t.volume_fraction_target), pct(t.volume_fraction_achieved)));
    row(out, "Compliance (initial / final)", &format!("{} J / {} J", fmt_sig(t.compliance_initial_j), fmt_sig(t.compliance_final_j)));
    row(out, "Stiffness gain over the even starting layout", &gain);
    if let Some(solid) = t.compliance_solid_j.filter(|c| c.is_finite()) {
        row(out, "Compliance of the whole part, no material removed", &format!("{} J", fmt_sig(solid)));
        match &t.final_shape {
            Some(shape) => {
                row(out, "Final shape solved as a plain part: compliance", &format!("{} J", fmt_sig(shape.compliance_j)));
                row(out, "Final shape: largest displacement", &mm(shape.max_displacement_m));
                row(out, "Final shape: volume kept", &pct(shape.volume_fraction));
                if let Some(ratio) = t.shape_stiffness_ratio() {
                    row(out, "Final shape: stiffness against the whole part", &pct(ratio));
                }
            }
            None => row(out, "Final shape solved as a plain part", "Not possible: see the warnings"),
        }
    }
    row(out, "Iterations", &t.iterations.to_string());
    row(out, "Convergence", if t.converged { "Converged (density change under tolerance)" } else { "Not converged (iteration limit reached)" });
    row(out, "SIMP penalization p", &fmt_sig(t.penalty));
    row(out, "Filter radius", &mm(t.filter_radius_m));
    if let Some(grey) = t.grey_measure.filter(|g| g.is_finite()) {
        row(out, "Grey measure (0 = all solid or void)", &pct(grey));
    }
    if let Some(beta) = t.projection_beta.filter(|b| b.is_finite()) {
        row(out, "Edge sharpness β", &fmt_sig(beta));
    }
    if t.final_shape.is_none() && sum.max_displacement_m.is_finite() {
        row(out, "Max displacement (final layout)", &mm(sum.max_displacement_m));
    }
    row(out, "Mesh", &format!("{} nodes, {} elements, {} DOFs", sum.node_count, sum.element_count, sum.dof_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if !t.compliance_history_j.is_empty() {
        out.push_str(
            "<p class=\"sub\">Compliance (lower is stiffer) against the optimization iteration. Early iterations can read low: \
             partly dense material counts as stiffer until the edges are sharpened.</p>\n",
        );
        out.push_str(&compliance_history_svg(&t.compliance_history_j));
    }
}

/// Inline SVG chart of the compliance in J (up) against the optimization iteration (across).
#[must_use]
pub fn compliance_history_svg(history: &[f64]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let c_max = history.iter().map(|c| finite(*c)).fold(0.0, f64::max);
    let c_min = history.iter().map(|c| finite(*c)).fold(f64::INFINITY, f64::min);
    let c_min = if c_min.is_finite() && c_min < c_max { c_min } else { 0.0 };
    let c_span = if c_max - c_min > 0.0 { c_max - c_min } else { 1.0 };
    let last = history.len().saturating_sub(1).max(1) as f64;
    let x_at = |i: usize| left + (i as f64 / last).clamp(0.0, 1.0) * (w - left - right);
    let y_at = |c: f64| base - (finite(c) - c_min).clamp(0.0, c_span) / c_span * (base - top);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Compliance against iteration\" id=\"topology-compliance\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} J</text>", left - 4.0, top + 4.0, fmt_sig(c_max));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} J</text>", left - 4.0, base, fmt_sig(c_min));
    let _ = writeln!(svg, "<text x=\"{left:.1}\" y=\"{:.1}\" font-size=\"11\">1</text>", base + 16.0);
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} (iteration)</text>",
        w - right,
        base + 16.0,
        history.len()
    );
    let pts: Vec<String> = history.iter().enumerate().map(|(i, c)| format!("{:.1},{:.1}", x_at(i), y_at(*c))).collect();
    let _ = writeln!(svg, "<polyline points=\"{}\" fill=\"none\" stroke=\"#2e7d32\" stroke-width=\"2\"/>", pts.join(" "));
    if let Some(final_c) = history.last() {
        let (x, y) = (x_at(history.len().saturating_sub(1)), y_at(*final_c));
        let _ = writeln!(svg, "<circle class=\"final\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"4\" fill=\"#2e7d32\"/>");
    }
    svg.push_str("</svg>\n");
    svg
}

/// The Harmonic Frequency Response Results section: the sweep, the damping ratio, the resonance
/// peak and the amplitude against frequency curve.
fn harmonic_results(out: &mut String, sum: &fx_fea_types::WireResultSummary, h: &WireHarmonicSummary) {
    let _ = writeln!(
        out,
        "<div class=\"banner ok\" id=\"harmonic-summary\"><strong>Resonance peak at {}</strong> with an amplitude of {} \
         (damping ζ = {}).</div>",
        hz(h.peak_frequency_hz),
        mm(h.peak_amplitude_m),
        pct(h.damping_ratio)
    );
    out.push_str("<h2>Harmonic Frequency Response Results</h2>\n<table id=\"harmonic-results\">\n");
    row(out, "Sweep", &format!("{} – {} ({} frequencies)", hz(h.start_hz), hz(h.stop_hz), h.sweep.len()));
    row(out, "Damping ratio ζ", &pct(h.damping_ratio));
    row(out, "Peak resonance frequency", &hz(h.peak_frequency_hz));
    row(out, "Peak amplitude", &mm(h.peak_amplitude_m));
    if let Some(p) = h.sweep.iter().find(|p| (p.frequency_hz - h.peak_frequency_hz).abs() <= 1e-9 * h.peak_frequency_hz.abs().max(1.0)) {
        row(out, "Phase at the peak", &format!("{}°", fmt_sig(p.phase_deg)));
    }
    if sum.max_von_mises_pa.is_finite() && sum.max_von_mises_pa > 0.0 {
        row(out, "Peak von Mises stress amplitude", &mpa(sum.max_von_mises_pa));
    }
    row(out, "Mesh", &format!("{} nodes, {} elements, {} DOFs", sum.node_count, sum.element_count, sum.dof_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if !h.sweep.is_empty() {
        out.push_str("<p class=\"sub\">Largest displacement amplitude against the excitation frequency:</p>\n");
        out.push_str(&frf_amplitude_svg(&h.sweep, h.peak_frequency_hz));
    }
}

/// Inline SVG chart of the largest displacement amplitude in mm (up) against the excitation
/// frequency in Hz (across), with the resonance peak marked.
#[must_use]
pub fn frf_amplitude_svg(sweep: &[WireHarmonicPoint], peak_frequency_hz: f64) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let f_lo = sweep.iter().map(|p| finite(p.frequency_hz)).fold(f64::INFINITY, f64::min);
    let f_hi = sweep.iter().map(|p| finite(p.frequency_hz)).fold(0.0, f64::max);
    let f_lo = if f_lo.is_finite() { f_lo } else { 0.0 };
    let f_span = if f_hi - f_lo > 0.0 { f_hi - f_lo } else { 1.0 };
    let a_max = sweep.iter().map(|p| finite(p.max_amplitude_m) * 1e3).fold(0.0, f64::max);
    let a_span = if a_max > 0.0 { a_max } else { 1.0 };
    let x_at = |f: f64| left + (finite(f) - f_lo).clamp(0.0, f_span) / f_span * (w - left - right);
    let y_at = |a_mm: f64| base - finite(a_mm) / a_span * (base - top);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Displacement amplitude against frequency\" id=\"frf-amplitude\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} mm</text>", left - 4.0, top + 4.0, fmt_sig(a_max));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0, base);
    let _ = writeln!(svg, "<text x=\"{left:.1}\" y=\"{:.1}\" font-size=\"11\">{} Hz</text>", base + 16.0, fmt_sig(f_lo));
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} Hz (frequency)</text>",
        w - right,
        base + 16.0,
        fmt_sig(f_hi)
    );
    let pts: Vec<String> = sweep.iter().map(|p| format!("{:.1},{:.1}", x_at(p.frequency_hz), y_at(p.max_amplitude_m * 1e3))).collect();
    let _ = writeln!(svg, "<polyline points=\"{}\" fill=\"none\" stroke=\"#1565c0\" stroke-width=\"2\"/>", pts.join(" "));
    let peak = sweep
        .iter()
        .filter(|p| p.max_amplitude_m.is_finite())
        .min_by(|a, b| (a.frequency_hz - peak_frequency_hz).abs().total_cmp(&(b.frequency_hz - peak_frequency_hz).abs()));
    if let Some(p) = peak {
        let (x, y) = (x_at(p.frequency_hz), y_at(p.max_amplitude_m * 1e3));
        let _ = writeln!(svg, "<line x1=\"{x:.1}\" y1=\"{top}\" x2=\"{x:.1}\" y2=\"{base}\" stroke=\"#c62828\" stroke-dasharray=\"4 3\"/>");
        let _ = writeln!(svg, "<circle class=\"peak\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"4\" fill=\"#c62828\"/>");
        let _ = writeln!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" fill=\"#c62828\">{} Hz</text>",
            (x + 6.0).min(w - right - 40.0),
            top + 10.0,
            fmt_sig(p.frequency_hz)
        );
    }
    svg.push_str("</svg>\n");
    svg
}

/// The drop test setup: the supports (usually none: the part falls freely), a note that loads
/// are not used, and only the active velocity inputs for the selected velocity mode.
fn drop_setup(out: &mut String, input: &HtmlReportInput<'_>) {
    let study = input.study;
    let supports: Vec<Value> = study.constraints.iter().filter(|c| !c.is_thermal()).filter_map(|c| serde_json::to_value(c).ok()).collect();
    if !supports.is_empty() {
        out.push_str("<h2>Supports</h2>\n");
        item_rows(out, input, &supports);
    }
    out.push_str("<h2>Loads</h2>\n<p class=\"sub\">A drop test needs no loads: the part falls under gravity onto a rigid floor.</p>\n");
    if let WireAnalysisType::DropTest {
        drop_height_m,
        initial_velocity_m_s,
        velocity_mode,
        floor_normal,
        floor_offset_m,
        floor_friction,
        duration_s,
        frames,
        dt_scale,
        nonlinear_geometry,
    } = &study.analysis
    {
        out.push_str("<h2>Drop test settings</h2>\n<table id=\"drop-settings\">\n");
        // A study saved before the mode existed shows the mode it runs with.
        match WireDropVelocityMode::resolve(*velocity_mode, *initial_velocity_m_s) {
            WireDropVelocityMode::AddToDropHeight => {
                row(out, "Velocity mode", "Add to drop height (fall speed plus extra initial velocity)");
                row(out, "Drop height", &format!("{} m", fmt_sig(*drop_height_m)));
                if initial_velocity_m_s.iter().any(|v| *v != 0.0) {
                    row(out, "Extra initial velocity", &vec3(*initial_velocity_m_s, "m/s"));
                }
            }
            WireDropVelocityMode::ReplaceDropHeight => {
                row(out, "Velocity mode", "Replace drop height (explicit launch velocity only)");
                row(out, "Launch velocity", &vec3(*initial_velocity_m_s, "m/s"));
                row(out, "Drop height", "Inactive (replaced by explicit launch velocity)");
            }
        }
        row(out, "Floor normal", &vec3(*floor_normal, ""));
        row(out, "Floor clearance", &mm(*floor_offset_m));
        row(out, "Floor friction μ", &fmt_sig(*floor_friction));
        row(out, "Simulated time", &ms(*duration_s));
        row(out, "Output frames", &frames.to_string());
        let effective_dt_scale = input
            .convergence
            .and_then(|c| c.impact.as_ref())
            .and_then(|impact| impact.runs.iter().find(|r| r.solve_hash == input.completed.staleness.solve_hash))
            .map_or(*dt_scale, |r| r.dt_scale);
        row(out, "Time-step fraction (of critical)", &fmt_sig(effective_dt_scale));
        row(out, "Large deformation", if *nonlinear_geometry { "On (total Lagrangian)" } else { "Off (small displacement)" });
        out.push_str("</table>\n");
    }
}

/// The random vibration setup: the supports (the shaker mounts), a note that loads are not used,
/// and the PSD settings with the breakpoint table.
fn psd_setup(out: &mut String, input: &HtmlReportInput<'_>) {
    let study = input.study;
    let supports: Vec<Value> = study.constraints.iter().filter(|c| !c.is_thermal()).filter_map(|c| serde_json::to_value(c).ok()).collect();
    out.push_str("<h2>Supports</h2>\n");
    item_rows(out, input, &supports);
    out.push_str("<h2>Loads</h2>\n<p class=\"sub\">A random vibration study needs no loads: the base acceleration PSD drives the supports.</p>\n");
    if let WireAnalysisType::RandomVibration { direction, damping_ratio, psd_table, log_log, max_modes } = &study.analysis {
        out.push_str("<h2>Random vibration settings</h2>\n<table id=\"psd-settings\">\n");
        row(out, "Base direction", &vec3(*direction, ""));
        row(out, "Damping ratio ζ", &pct(*damping_ratio));
        row(out, "Modes asked for", &max_modes.to_string());
        row(out, "Interpolation", if *log_log { "Log–log" } else { "Linear" });
        out.push_str("</table>\n");
        out.push_str("<table class=\"grid num\" id=\"psd-table\"><tr><th>Frequency</th><th>PSD</th></tr>\n");
        for [f, g2] in psd_table {
            let _ = writeln!(out, "<tr><td>{}</td><td>{} g²/Hz</td></tr>", hz(*f), fmt_sig(*g2));
        }
        out.push_str("</table>\n");
    }
}

/// The CFD setup: a note that supports and loads are not used, and the flow settings.
fn cfd_setup(out: &mut String, input: &HtmlReportInput<'_>) {
    let study = input.study;
    out.push_str(
        "<h2>Supports and loads</h2>\n<p class=\"sub\">A CFD study needs no supports or loads: the flow domain and the solid heat \
         power are its boundary conditions.</p>\n",
    );
    if let WireAnalysisType::CfdFlow {
        mode,
        flow_axis,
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
        turbulence,
        inlet_faces,
        outlet_faces,
        inlet_face_refs,
        outlet_face_refs,
    } = &study.analysis
    {
        out.push_str("<h2>CFD settings</h2>\n<table id=\"cfd-settings\">\n");
        row(out, "Flow mode", flow_mode_label(*mode));
        row(out, "Flow direction", flow_axis.label());
        // Body-qualified ports replace the plain names (which name faces of the first body).
        let port = |refs: &[fx_fea_types::WireFaceRef], names: &[String]| {
            if refs.is_empty() { names.join(", ") } else { refs.iter().map(|r| face_ref_label(input, r)).collect::<Vec<_>>().join(", ") }
        };
        if !inlet_faces.is_empty() || !inlet_face_refs.is_empty() {
            row(out, "Inlet faces", &port(inlet_face_refs, inlet_faces));
        }
        if !outlet_faces.is_empty() || !outlet_face_refs.is_empty() {
            row(out, "Outlet faces", &port(outlet_face_refs, outlet_faces));
        }
        row(out, "Inlet velocity", &format!("{} m/s", fmt_sig(*inlet_velocity_m_s)));
        row(out, "Outlet gauge pressure", &format!("{} Pa", fmt_sig(*outlet_pressure_pa)));
        row(out, "Fluid density", &format!("{} kg/m³", fmt_sig(*fluid_density_kg_m3)));
        row(out, "Fluid dynamic viscosity", &format!("{} Pa·s", fmt_sig(*fluid_viscosity_pa_s)));
        row(out, "Cell size", &if *cell_size_m > 0.0 { mm(*cell_size_m) } else { "Automatic".to_owned() });
        row(out, "Most steps", &max_steps.to_string());
        row(out, "Turbulence model requested", if *turbulence { "Smagorinsky (LES)" } else { "No explicit request" });
        row(out, "Conjugate heat transfer", if *thermal_coupling { "On" } else { "Off" });
        if *thermal_coupling {
            row(out, "Fluid thermal conductivity", &format!("{} W/(m·K)", fmt_sig(*fluid_conductivity_w_m_k)));
            row(out, "Fluid specific heat", &format!("{} J/(kg·K)", fmt_sig(*fluid_specific_heat_j_kg_k)));
            row(out, "Inlet temperature", &celsius(*inlet_temp_c));
            row(out, "Solid heat power", &format!("{} W", fmt_sig(*solid_heat_power_w)));
        }
        out.push_str("</table>\n");
    }
}

/// The plane a topology layout is mirrored about, by the axis normal to it.
fn symmetry_label(axis: WireSymmetryAxis) -> &'static str {
    match axis {
        WireSymmetryAxis::X => "About the YZ plane (normal to X)",
        WireSymmetryAxis::Y => "About the XZ plane (normal to Y)",
        WireSymmetryAxis::Z => "About the XY plane (normal to Z)",
    }
}

/// `External Wind Tunnel` or `Internal Duct`.
fn flow_mode_label(mode: WireFlowMode) -> &'static str {
    match mode {
        WireFlowMode::External => "External Wind Tunnel",
        WireFlowMode::Internal => "Internal Duct",
    }
}

/// The CFD Airflow & Conjugate Heat Transfer section: flow mode, grid, convergence,
/// Reynolds number, peak speed, pressure drop, drag and lift, the fluid and solid temperatures,
/// and streamline plots in two planes through the flow direction.
fn cfd_results(out: &mut String, study: &FeaStudy, sum: &fx_fea_types::WireResultSummary, c: &WireCfdSummary) {
    let headline = match c.mode {
        WireFlowMode::External => {
            format!(
                "Drag F<sub>D</sub> {} N, transverse force magnitude {} N",
                html_escape(&fmt_sig(c.drag_force_n)),
                html_escape(&fmt_sig(c.lift_force_n))
            )
        }
        WireFlowMode::Internal => format!("Pressure drop ΔP {} Pa", html_escape(&fmt_sig(c.pressure_drop_pa))),
    };
    let _ = writeln!(
        out,
        "<div class=\"banner {}\" id=\"cfd-summary\"><strong>{headline}</strong> at Re = {}, peak speed {} m/s{}.</div>",
        if c.steady_converged { "ok" } else { "warn" },
        html_escape(&fmt_sig(c.reynolds_number)),
        html_escape(&fmt_sig(c.max_velocity_m_s)),
        match (c.steady_converged, c.time_averaged()) {
            (true, Some(true)) => ", time averages converged",
            (false, Some(true)) => ", time averages did not converge",
            (true, Some(false)) => ", steady state reached",
            (false, Some(false)) => ", the flow did not reach a steady state",
            (true, None) => ", converged",
            (false, None) => ", did not converge",
        }
    );
    out.push_str("<h2>CFD Airflow &amp; Conjugate Heat Transfer</h2>\n<table id=\"cfd-results\">\n");
    row(out, "Flow mode", flow_mode_label(c.mode));
    row(
        out,
        "Turbulence model used",
        match c.smagorinsky_enabled {
            Some(true) => "Smagorinsky (LES)",
            Some(false) => "No subgrid model",
            None => "Not recorded",
        },
    );
    row(out, "Grid dimensions", &format!("{} × {} × {} cells", c.grid_dims[0], c.grid_dims[1], c.grid_dims[2]));
    row(out, "Cell size", &mm(c.cell_size_m));
    row(out, "Fluid cells", &c.fluid_cells.to_string());
    let residual = c.convergence.as_ref().and_then(|r| r.largest_residual().map(|x| (r, x))).map_or_else(String::new, |(r, x)| {
        let mean = if r.averaged { "time-averaged " } else { "" };
        format!(", largest residual {:.1e} ({mean}{}; tolerance {:.0e})", x.value, x.quantity, r.tolerance)
    });
    row(
        out,
        if c.time_averaged() == Some(true) { "Time-average convergence" } else { "Convergence" },
        &format!("{} after {} steps{residual}", if c.steady_converged { "Converged" } else { "Not converged" }, c.steps_run),
    );
    if let Some(record) = &c.convergence
        && let Some(steps) = record.force_interval_override()
    {
        row(out, "Force comparison interval", &format!("{steps} steps"));
        row(out, "Velocity comparison interval", &format!("{} steps", record.window_steps));
    }
    row(out, "Reynolds number Re", &fmt_sig(c.reynolds_number));
    row(out, "Max velocity", &format!("{} m/s", fmt_sig(c.max_velocity_m_s)));
    row(out, "Mean inlet / outlet pressure", &format!("{} Pa / {} Pa", fmt_sig(c.mean_inlet_pressure_pa), fmt_sig(c.mean_outlet_pressure_pa)));
    row(out, "Pressure drop ΔP", &format!("{} Pa", fmt_sig(c.pressure_drop_pa)));
    row(out, "Drag F_D", &format!("{} N", fmt_sig(c.drag_force_n)));
    row(out, "Transverse force magnitude", &format!("{} N", fmt_sig(c.lift_force_n)));
    row(out, "Fluid force (X, Y, Z)", &vec3(c.total_force_n, "N"));
    if c.min_temperature_c.is_some() || c.max_temperature_c.is_some() {
        let t = |v: Option<f64>| v.map_or_else(|| "—".to_owned(), celsius);
        row(out, "Fluid and solid temperature range", &format!("{} / {}", t(c.min_temperature_c), t(c.max_temperature_c)));
    }
    if let Some(t) = c.max_solid_temperature_c {
        let qualifier = if c.solid_temperature_indicative() { " (indicative only)" } else { "" };
        row(out, "Max Solid °C", &format!("{}{qualifier}", celsius(t)));
    }
    row(out, "Solid mesh", &format!("{} nodes, {} elements", sum.node_count, sum.element_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if !c.steady_converged {
        let advice = if c.steps_run >= u64::from(crate::CFD_STEPS_RANGE.1) {
            "This run reached the current maximum step count. Check the inlet and outlet boundary conditions and compare forces and pressure drop on a finer grid."
        } else {
            "Increase Max Steps and check the results on a finer grid before using the forces."
        };
        let _ = writeln!(out, "<p class=\"sub\">The convergence test did not pass. {advice}</p>");
    }
    if c.max_solid_temperature_c.is_some()
        && let Some(f) = c.fluid_conductivity_factor.filter(|_| c.solid_temperature_indicative())
    {
        let _ = writeln!(
            out,
            "<p class=\"sub warn\" id=\"cfd-temperature-indicative\">The part temperatures are indicative only. The solver raised the fluid conductivity by a factor of {}× to keep the temperature field stable on this grid. That can overstate heat transfer and underpredict the part temperature. Solve with the fluid's actual conductivity and check the temperature against a hand estimate or a test.</p>",
            html_escape(&fmt_sig(f))
        );
    }
    if !c.streamlines.is_empty() {
        let axis = match &study.analysis {
            WireAnalysisType::CfdFlow { flow_axis, .. } => *flow_axis,
            _ => WireFlowAxis::PlusX,
        };
        let along = axis.axis_index();
        let (first, second) = match along {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        let _ = writeln!(
            out,
            "<p class=\"sub\">{} streamlines coloured by speed (blue slow → red fast), in two planes through the flow direction {}:</p>",
            c.streamlines.len(),
            axis.label()
        );
        out.push_str(&cfd_streamlines_svg("cfd-streamlines-top", &c.streamlines, along, first));
        out.push_str(&cfd_streamlines_svg("cfd-streamlines-side", &c.streamlines, along, second));
    }
}

/// Most streamlines and points per streamline drawn in a report plot.
const MAX_REPORT_STREAMLINES: usize = 400;
const MAX_REPORT_STREAMLINE_POINTS: usize = 200;
/// Speed colour ramp of the streamline plots, slow (blue) to fast (red).
const SPEED_RAMP: [&str; 6] = ["#1565c0", "#0097a7", "#43a047", "#f9a825", "#ef6c00", "#c62828"];

/// Inline SVG of CFD streamlines projected on the plane of axes `h` (horizontal, `0` X .. `2`
/// Z) and `v` (vertical), at equal scale, each run of points coloured by its speed. Points that
/// are not finite are skipped.
#[must_use]
pub fn cfd_streamlines_svg(id: &str, streamlines: &[WireStreamline], h: usize, v: usize) -> String {
    const AXES: [&str; 3] = ["X", "Y", "Z"];
    let (w, ht, pad) = (420.0_f64, 240.0_f64, 22.0_f64);
    let (h, v) = (h.min(2), v.min(2));
    let lines: Vec<&WireStreamline> = streamlines.iter().take(MAX_REPORT_STREAMLINES).collect();
    let coord = |p: &[f64; 3], i: usize| p.get(i).copied().filter(|c| c.is_finite());
    let pts = || lines.iter().flat_map(|l| l.points_m.iter()).filter_map(|p| Some((coord(p, h)?, coord(p, v)?)));
    let (mut h_lo, mut h_hi, mut v_lo, mut v_hi) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for (a, b) in pts() {
        (h_lo, h_hi, v_lo, v_hi) = (h_lo.min(a), h_hi.max(a), v_lo.min(b), v_hi.max(b));
    }
    let speed_max = lines.iter().flat_map(|l| l.speed_m_s.iter()).copied().filter(|s| s.is_finite()).fold(0.0, f64::max);
    let any = h_lo <= h_hi && v_lo <= v_hi;
    let span = |lo: f64, hi: f64| if any && hi > lo { hi - lo } else { 1.0 };
    let (h_span, v_span) = (span(h_lo, h_hi), span(v_lo, v_hi));
    let scale = ((w - 2.0 * pad) / h_span).min((ht - 2.0 * pad) / v_span);
    let (h0, v0) = if any { (h_lo, v_lo) } else { (0.0, 0.0) };
    let x_off = pad + ((w - 2.0 * pad) - h_span * scale) * 0.5;
    let y_off = pad + ((ht - 2.0 * pad) - v_span * scale) * 0.5;
    let x_at = |a: f64| x_off + (a - h0) * scale;
    let y_at = |b: f64| ht - (y_off + (b - v0) * scale);
    let bucket = |s: f64| {
        if speed_max > 0.0 && s.is_finite() {
            ((s.max(0.0) / speed_max * (SPEED_RAMP.len() - 1) as f64).round() as usize).min(SPEED_RAMP.len() - 1)
        } else {
            0
        }
    };
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{ht}\" viewBox=\"0 0 {w} {ht}\" role=\"img\" \
         aria-label=\"Streamlines in the {}–{} plane\" id=\"{}\">\n",
        AXES[h],
        AXES[v],
        html_escape(id)
    );
    let _ = writeln!(svg, "<text x=\"6\" y=\"14\" font-size=\"11\">{}–{} plane</text>", AXES[h], AXES[v]);
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} →</text>", w - 6.0, ht - 6.0, AXES[h]);
    let _ = writeln!(svg, "<text x=\"6\" y=\"{:.1}\" font-size=\"11\">↑ {}</text>", ht - 6.0, AXES[v]);
    for line in &lines {
        let stride = line.points_m.len().div_ceil(MAX_REPORT_STREAMLINE_POINTS).max(1);
        let mut run: Vec<String> = Vec::new();
        let mut run_colour = usize::MAX;
        for (i, p) in line.points_m.iter().enumerate().step_by(stride) {
            let (Some(a), Some(b)) = (coord(p, h), coord(p, v)) else {
                flush_run(&mut svg, &mut run, run_colour);
                continue;
            };
            let colour = bucket(line.speed_m_s.get(i).copied().unwrap_or(0.0));
            let point = format!("{:.1},{:.1}", x_at(a), y_at(b));
            if colour != run_colour && !run.is_empty() {
                // Close the run at this point so the line stays continuous across colours.
                run.push(point.clone());
                flush_run(&mut svg, &mut run, run_colour);
            }
            run_colour = colour;
            run.push(point);
        }
        flush_run(&mut svg, &mut run, run_colour);
    }
    if speed_max > 0.0 {
        let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"14\" font-size=\"11\" text-anchor=\"end\">max {} m/s</text>", w - 6.0, fmt_sig(speed_max));
    }
    svg.push_str("</svg>\n");
    svg
}

/// Write `run` as one polyline in ramp colour `colour` (when it has two points or more) and clear it.
fn flush_run(svg: &mut String, run: &mut Vec<String>, colour: usize) {
    if run.len() >= 2 {
        let stroke = SPEED_RAMP.get(colour).copied().unwrap_or(SPEED_RAMP[0]);
        let _ = writeln!(svg, "<polyline class=\"streamline\" points=\"{}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"1.4\"/>", run.join(" "));
    }
    run.clear();
}

/// Seconds as milliseconds.
fn ms(t: f64) -> String {
    format!("{} ms", fmt_sig(t * 1e3))
}

/// Keep energy conservation separate from stress accuracy and the impact margin.
fn drop_results(out: &mut String, sum: &fx_fea_types::WireResultSummary, d: &WireDropSummary, assessment: &SafetyAssessment) {
    let launch_speed = d.launch_speed_m_s.unwrap_or(d.impact_velocity_m_s);
    let _ = writeln!(
        out,
        "<div class=\"banner warn\" id=\"drop-summary\"><strong>Impact safety — {}</strong> {} Impact verdict WITHHELD.</div>",
        safety_status(assessment.status),
        html_escape(&assessment.reason)
    );
    out.push_str("<h2>Drop Test Results</h2>\n<table id=\"drop-results\">\n");
    safety_rows(out, assessment);
    if d.floor_contact_detected
        && let Some(sf) = assessment.diagnostic_safety_factor
    {
        row(out, "Diagnostic safety factor", &fmt_sig(sf));
    }
    row(out, "Launch speed", &format!("{} m/s", fmt_sig(launch_speed)));
    let observed = if d.floor_contact_detected {
        d.observed_impact_speed_m_s.map_or_else(|| "Unavailable".to_owned(), |v| format!("{} m/s", fmt_sig(v)))
    } else {
        "No floor contact during simulated interval".to_owned()
    };
    row(out, "Observed impact speed", &observed);
    row(out, "Duration", &ms(d.duration_s));
    row(out, "Time increments", &d.increments.to_string());
    row(out, "Smallest time increment", &format!("{} µs", fmt_sig(d.min_dt_s * 1e6)));
    row(out, "Peak von Mises stress", &mpa(d.peak_von_mises_pa));
    row(out, "Peak displacement", &mm(d.peak_displacement_m));
    row(out, "Peak contact force (window average)", &format!("{} N", fmt_sig(d.peak_contact_force_n)));
    row(out, "Peak deceleration from averaged force", &format!("{} g", fmt_sig(d.peak_deceleration_g)));
    let energy_status = if !d.energy_balance_rel.is_finite() || d.energy_balance_rel < 0.0 {
        "Unavailable"
    } else if d.energy_balance_rel > DROP_ENERGY_BALANCE_WARN {
        "Above 5% limit"
    } else {
        "Within 5% limit"
    };
    row(out, "Energy balance error", &pct(d.energy_balance_rel));
    row(out, "Time stepping (energy balance)", energy_status);
    row(out, "Mesh", &format!("{} nodes, {} elements, {} DOFs", sum.node_count, sum.element_count, sum.dof_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    out.push_str(
        "<p class=\"sub\">Peak stress and force are the largest averages over the part's own short time, three times its volume over its surface area \
         and speed of sound, which does not change with the mesh. Saved frames show instantaneous samples. The energy balance counts what the floor \
         takes, so a small error shows only that the time stepping was stable.</p>\n",
    );
    if d.energy_balance_rel.is_finite() && d.energy_balance_rel > DROP_ENERGY_BALANCE_WARN {
        out.push_str(
            "<p class=\"sub\">The energy balance error is above 5%: try a smaller time-step fraction or a finer mesh before trusting the peaks.</p>\n",
        );
    }
    if !d.history.is_empty() {
        out.push_str("<p class=\"sub\">Kinetic (blue) and internal strain (red) energy against time:</p>\n");
        out.push_str(&drop_energy_svg(&d.history));
        out.push_str("<p class=\"sub\">Peak von Mises stress against time:</p>\n");
        out.push_str(&drop_stress_svg(&d.history));
    }
}

/// Render the worker measurements, including intermediate runs whose warnings may
/// differ from the final solve. No individual run confers an impact verdict.
fn impact_results(out: &mut String, impact: &ImpactConvergence, assessment: &SafetyAssessment) {
    out.push_str("<h2>Impact convergence study</h2>\n<table id=\"impact-convergence\">\n");
    let check = |converged, change| {
        let status = if converged { "Converged" } else { "Unresolved" };
        format!("{status} (largest peak change {})", pct(change))
    };
    row(out, "Time-step refinement", &check(impact.time_converged, impact.time_peak_change_rel));
    row(out, "Mesh refinement", &check(impact.mesh_converged, impact.mesh_peak_change_rel));
    if assessment.status != SafetyStatus::NoContact {
        let ambiguity = if assessment.status == SafetyStatus::Unavailable || impact.safety_factor_range.is_none() {
            "Undetermined — incomplete strength data"
        } else if impact.threshold_ambiguous {
            "Yes — uncertainty reaches SF = 1 or a body lacks yield data"
        } else if !impact.time_converged || !impact.mesh_converged || assessment.status == SafetyStatus::Unresolved {
            "Undetermined — refinement unresolved"
        } else {
            "No overlap detected in the numerical checks"
        };
        row(out, "Yield threshold ambiguity", ambiguity);
        if assessment.status != SafetyStatus::Unavailable
            && impact.runs.iter().all(|r| r.floor_contact_detected)
            && let Some([low, high]) = impact.safety_factor_range
        {
            row(out, "Observed diagnostic safety factor range", &format!("{} to {} (sampled runs only)", fmt_sig(low), fmt_sig(high)));
        }
    }
    out.push_str(
        "</table>\n<p class=\"sub\">Compare peak stress and displacement across time steps on each mesh, then across meshes at the smallest time step. \
         The 5% limit applies to each successive change in stress and displacement only. \
         Peak stress and force are averaged over the part's own short time, the same on every mesh. Numerical convergence alone cannot validate impact safety.</p>\n\
         <table class=\"grid num\" id=\"impact-runs\"><tr><th>Run</th><th>Mesh</th><th>Target size</th><th>Elements</th><th>Nodes</th>\
         <th>Time-step fraction</th><th>Increments</th><th>Min step (µs)</th><th>Duration</th><th>Floor contact</th><th>Peak force (window average, N)</th>\
         <th>Peak von Mises</th><th>Energy error</th></tr>\n",
    );
    for (i, run) in impact.runs.iter().enumerate() {
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td>\
             <td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            i + 1,
            html_escape(&run.mesh_label),
            mm(run.target_size_m),
            run.element_count,
            run.node_count,
            fmt_sig(run.dt_scale),
            run.increments,
            fmt_sig(run.min_dt_s * 1e6),
            ms(run.duration_s),
            if run.floor_contact_detected { "Yes" } else { "No" },
            fmt_sig(run.peak_contact_force_n),
            mpa(run.peak_von_mises_pa),
            pct(run.energy_balance_rel)
        );
    }
    out.push_str("</table>\n");
    if impact.runs.iter().any(|r| !r.bodies.is_empty()) {
        out.push_str(
            "<h3>Per-body peaks</h3>\n<table class=\"grid num\" id=\"impact-body-peaks\"><tr><th>Run</th><th>Body</th><th>Elements</th>\
             <th>Nodes</th><th>Peak von Mises</th><th>Peak displacement</th></tr>\n",
        );
        for (i, run) in impact.runs.iter().enumerate() {
            for body in &run.bodies {
                let _ = writeln!(
                    out,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    html_escape(&body.id),
                    body.element_count,
                    body.node_count,
                    mpa(body.max_von_mises_pa),
                    mm(body.max_displacement_m)
                );
            }
        }
        out.push_str("</table>\n");
    }
    out.push_str("<h3>Run details</h3>\n<table class=\"grid\"><tr><th>Run</th><th>Solve hash</th><th>Warnings</th></tr>\n");
    for (i, run) in impact.runs.iter().enumerate() {
        let warnings = run.warnings.iter().map(|w| html_escape(w)).collect::<Vec<_>>().join("<br>");
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td><code>{}</code></td><td>{}</td></tr>",
            i + 1,
            html_escape(&run.solve_hash),
            if warnings.is_empty() { "—" } else { &warnings }
        );
    }
    out.push_str("</table>\n");
}

/// Energy balance error above which a drop test result is flagged.
pub use crate::converge::DROP_ENERGY_BALANCE_WARN;

/// One series of a [`time_series_svg`] chart: its CSS class, colour and `(x, y)` points.
struct Series<'a> {
    class: &'a str,
    colour: &'a str,
    points: Vec<(f64, f64)>,
}

/// Inline SVG line chart of one or more series sharing linear axes from 0, labelled with
/// `x_unit` and `y_unit`.
fn time_series_svg(id: &str, aria: &str, x_unit: &str, y_unit: &str, series: &[Series<'_>]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let all = || series.iter().flat_map(|s| s.points.iter());
    let x_max = all().map(|p| finite(p.0).max(0.0)).fold(0.0, f64::max);
    let y_max = all().map(|p| finite(p.1).max(0.0)).fold(0.0, f64::max);
    let x_span = if x_max > 0.0 { x_max } else { 1.0 };
    let y_span = if y_max > 0.0 { y_max } else { 1.0 };
    let x_at = |x: f64| left + finite(x).clamp(0.0, x_span) / x_span * (w - left - right);
    let y_at = |y: f64| base - finite(y).clamp(0.0, y_span) / y_span * (base - top);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"{}\" id=\"{}\">\n",
        html_escape(aria),
        html_escape(id)
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ =
        writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} {y_unit}</text>", left - 4.0, top + 4.0, fmt_sig(y_max));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0, base);
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} {x_unit}</text>",
        w - right,
        base + 16.0,
        fmt_sig(x_max)
    );
    for s in series {
        let pts: Vec<String> = s.points.iter().map(|p| format!("{:.1},{:.1}", x_at(p.0), y_at(p.1))).collect();
        let _ =
            writeln!(svg, "<polyline class=\"{}\" points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"2\"/>", s.class, pts.join(" "), s.colour);
    }
    svg.push_str("</svg>\n");
    svg
}

/// Inline SVG chart of the kinetic (blue) and internal (red) energy in J against time in ms.
#[must_use]
pub fn drop_energy_svg(history: &[WireDropHistoryPoint]) -> String {
    let kinetic = history.iter().map(|p| (p.time_s * 1e3, p.kinetic_energy_j)).collect();
    let internal = history.iter().map(|p| (p.time_s * 1e3, p.internal_energy_j)).collect();
    time_series_svg(
        "drop-energy",
        "Kinetic and internal energy against time",
        "ms (time)",
        "J",
        &[Series { class: "kinetic", colour: "#1565c0", points: kinetic }, Series { class: "internal", colour: "#c62828", points: internal }],
    )
}

/// Inline SVG chart of the peak von Mises stress in MPa against time in ms.
#[must_use]
pub fn drop_stress_svg(history: &[WireDropHistoryPoint]) -> String {
    let stress = history.iter().map(|p| (p.time_s * 1e3, p.max_von_mises_pa * 1e-6)).collect();
    time_series_svg(
        "drop-stress",
        "Peak von Mises stress against time",
        "ms (time)",
        "MPa",
        &[Series { class: "stress", colour: "#6a1b9a", points: stress }],
    )
}

/// The Random Vibration (PSD) Results section: the input RMS, the modes superposed, the 1σ and
/// 3σ displacement and stress, and the input PSD and modal RMS charts.
fn psd_results(out: &mut String, study: &FeaStudy, sum: &fx_fea_types::WireResultSummary, p: &WirePsdSummary, assessment: &SafetyAssessment) {
    let _ = writeln!(
        out,
        "<div class=\"banner ok\" id=\"psd-summary\"><strong>3σ peak von Mises {}</strong> (1σ RMS {}) under {} g RMS base input, {} \
         mode{} superposed.</div>",
        mpa(p.max_von_mises_3sigma_pa),
        mpa(p.max_von_mises_1sigma_pa),
        fmt_sig(p.input_rms_g),
        p.modes_used,
        if p.modes_used == 1 { "" } else { "s" }
    );
    out.push_str("<h2>Random Vibration (PSD) Results</h2>\n<table id=\"psd-results\">\n");
    row(out, "Input RMS acceleration", &format!("{} g", fmt_sig(p.input_rms_g)));
    row(out, "Base direction", &vec3(p.direction, ""));
    row(out, "Modes superposed", &p.modes_used.to_string());
    row(out, "Max displacement (1σ RMS)", &mm(p.max_disp_1sigma_m));
    row(out, "Max displacement (3σ peak)", &mm(p.max_disp_3sigma_m));
    row(out, "Max von Mises stress (1σ RMS)", &mpa(p.max_von_mises_1sigma_pa));
    row(out, "Max von Mises stress (3σ peak)", &mpa(p.max_von_mises_3sigma_pa));
    safety_rows(out, assessment);
    match crate::headline_safety_factor(sum, None) {
        crate::HeadlineSafetyFactor::Value(sf) => row(out, "3σ safety factor against yield", &fmt_sig(sf)),
        crate::HeadlineSafetyFactor::None => {
            let missing = crate::missing_strength_bodies(sum);
            if !missing.is_empty() {
                let noun = if missing.len() == 1 { "body" } else { "bodies" };
                row(
                    out,
                    "3σ safety factor against yield",
                    &format!("— (withheld: missing yield strength for stressed {noun}: {})", missing.join(", ")),
                );
            }
        }
        crate::HeadlineSafetyFactor::Withheld => {}
    }
    row(out, "Mesh", &format!("{} nodes, {} elements, {} DOFs", sum.node_count, sum.element_count, sum.dof_count));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if let WireAnalysisType::RandomVibration { psd_table, .. } = &study.analysis
        && psd_table.len() >= 2
    {
        out.push_str("<p class=\"sub\">Input acceleration PSD (g²/Hz against Hz, log–log axes):</p>\n");
        out.push_str(&psd_spectrum_svg(psd_table));
    }
    if !p.modal_frequencies_hz.is_empty() && !p.modal_rms.is_empty() {
        out.push_str("<p class=\"sub\">RMS response of each superposed mode against its natural frequency:</p>\n");
        out.push_str(&modal_rms_svg(&p.modal_frequencies_hz, &p.modal_rms));
    }
}

/// Base-10 logarithm for chart placement only, from the float's exponent and an `atanh` series
/// of its mantissa (plain arithmetic, so the same bits on every platform). `None` for values
/// that are not finite and positive.
fn chart_log10(v: f64) -> Option<f64> {
    if !v.is_finite() || v <= 0.0 {
        return None;
    }
    let mut m = v;
    let mut e = 0.0;
    while m >= 2.0 {
        m *= 0.5;
        e += 1.0;
    }
    while m < 1.0 {
        m *= 2.0;
        e -= 1.0;
    }
    // ln(m) = 2 atanh((m - 1) / (m + 1)), |z| <= 1/3.
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let (mut term, mut sum) = (z, 0.0);
    for k in 0..12 {
        sum += term / f64::from(2 * k + 1);
        term *= z2;
    }
    const LN_2: f64 = std::f64::consts::LN_2;
    const LN_10: f64 = std::f64::consts::LN_10;
    Some((2.0 * sum + e * LN_2) / LN_10)
}

/// Inline SVG log–log chart of the input acceleration PSD breakpoints (g²/Hz against Hz). Points
/// at 0 Hz or 0 g²/Hz cannot sit on log axes and are left out.
#[must_use]
pub fn psd_spectrum_svg(table: &[[f64; 2]]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let pts: Vec<(f64, f64, f64, f64)> = table.iter().filter_map(|[f, g]| Some((chart_log10(*f)?, chart_log10(*g)?, *f, *g))).collect();
    let (fx_lo, fx_hi) = pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
    let (gy_lo, gy_hi) = pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
    let (fx_lo, fx_hi) = if fx_lo.is_finite() && fx_hi > fx_lo { (fx_lo, fx_hi) } else { (0.0, 1.0) };
    let (gy_lo, gy_hi) = if gy_lo.is_finite() && gy_hi > gy_lo {
        (gy_lo, gy_hi)
    } else if gy_lo.is_finite() {
        (gy_lo - 0.5, gy_lo + 0.5)
    } else {
        (0.0, 1.0)
    };
    let x_at = |lx: f64| left + (lx - fx_lo) / (fx_hi - fx_lo) * (w - left - right);
    let y_at = |ly: f64| base - (ly - gy_lo) / (gy_hi - gy_lo) * (base - top);
    let label = |vals: &[(f64, f64, f64, f64)], pick: fn(&(f64, f64, f64, f64)) -> f64, max: bool| {
        let v = vals.iter().map(pick).fold(if max { f64::NEG_INFINITY } else { f64::INFINITY }, if max { f64::max } else { f64::min });
        fmt_sig(v)
    };
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Input acceleration PSD against frequency\" id=\"psd-spectrum\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    if !pts.is_empty() {
        let _ = writeln!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>",
            left - 4.0,
            top + 4.0,
            label(&pts, |p| p.3, true)
        );
        let _ = writeln!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>",
            left - 4.0,
            base,
            label(&pts, |p| p.3, false)
        );
        let _ = writeln!(svg, "<text x=\"{left:.1}\" y=\"{:.1}\" font-size=\"11\">{} Hz</text>", base + 16.0, label(&pts, |p| p.2, false));
        let _ = writeln!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} Hz (frequency)</text>",
            w - right,
            base + 16.0,
            label(&pts, |p| p.2, true)
        );
    }
    let line: Vec<String> = pts.iter().map(|p| format!("{:.1},{:.1}", x_at(p.0), y_at(p.1))).collect();
    let _ = writeln!(svg, "<polyline points=\"{}\" fill=\"none\" stroke=\"#ef6c00\" stroke-width=\"2\"/>", line.join(" "));
    for p in &pts {
        let _ = writeln!(svg, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"3\" fill=\"#ef6c00\"/>", x_at(p.0), y_at(p.1));
    }
    svg.push_str("</svg>\n");
    svg
}

/// Inline SVG bar chart of each superposed mode's RMS response (normalised to the largest),
/// one bar per mode labelled with its frequency.
#[must_use]
pub fn modal_rms_svg(frequencies_hz: &[f64], modal_rms: &[f64]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let n = frequencies_hz.len().min(modal_rms.len());
    let finite = |v: f64| if v.is_finite() { v.abs() } else { 0.0 };
    let r_max = modal_rms.iter().take(n).map(|r| finite(*r)).fold(0.0, f64::max);
    let r_span = if r_max > 0.0 { r_max } else { 1.0 };
    let slot = (w - left - right) / n.max(1) as f64;
    let bar = (slot * 0.7).max(1.0);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Modal RMS response by mode\" id=\"psd-modal-rms\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">100%</text>", left - 4.0, top + 4.0);
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0, base);
    for (i, (f, r)) in frequencies_hz.iter().zip(modal_rms).take(n).enumerate() {
        let height = finite(*r) / r_span * (base - top);
        let x = left + i as f64 * slot + (slot - bar) * 0.5;
        let _ = writeln!(
            svg,
            "<rect class=\"mode\" x=\"{x:.1}\" y=\"{:.1}\" width=\"{bar:.1}\" height=\"{height:.1}\" fill=\"#00838f\"><title>{} Hz</title></rect>",
            base - height,
            fmt_sig(*f)
        );
        if n <= 12 {
            let _ = writeln!(
                svg,
                "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"10\" text-anchor=\"middle\">{}</text>",
                x + bar * 0.5,
                base + 14.0,
                fmt_sig(*f)
            );
        }
    }
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">Hz (mode)</text>", w - right, base + 30.0);
    svg.push_str("</svg>\n");
    svg
}

/// The Contact Pairs table of the setup: name, both sides, friction and penalty scale.
fn contact_setup(out: &mut String, input: &HtmlReportInput<'_>) {
    let study = input.study;
    let side = |refs: &[fx_fea_types::WireFaceRef]| -> String {
        if study.is_multibody() {
            refs.iter().map(|r| html_escape(&face_ref_label(input, r))).collect::<Vec<_>>().join(", ")
        } else {
            refs.iter().map(|r| format!("body {} {}", r.body + 1, html_escape(&r.face))).collect::<Vec<_>>().join(", ")
        }
    };
    out.push_str(
        "<h2>Contact pairs</h2>\n<table class=\"grid\" id=\"contact-setup\"><tr><th>Name</th><th>Main faces</th><th>Secondary faces</th>\
         <th>Friction μ</th><th>Penalty scale</th></tr>\n",
    );
    for c in &study.contacts {
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            html_escape(&c.name),
            side(&c.main),
            side(&c.secondary),
            fmt_sig(c.friction),
            c.penalty_scale.map_or_else(|| "1 (automatic)".to_owned(), fmt_sig)
        );
    }
    out.push_str("</table>\n");
}

/// The Nonlinear Static Results section: a banner when the full load was not reached, the
/// convergence metrics, the load–displacement curve and the contact pairs' results.
fn nonlinear_results(out: &mut String, input: &HtmlReportInput<'_>, nl: &WireNonlinearSummary) {
    let target = match &input.study.analysis {
        WireAnalysisType::NonlinearStatic { arc_length: Some(arc), .. } => arc.max_load_factor,
        _ => 1.0,
    };
    if crate::sweep::load_factor_mismatch(input.study, &input.completed.summary).is_none() {
        let _ = writeln!(
            out,
            "<div class=\"banner ok\" id=\"nonlinear-summary\"><strong>Full load reached</strong> in {} converged increments.</div>",
            nl.converged_increments
        );
    } else {
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"nonlinear-summary\"><strong>Stopped at {}% of the load</strong> (λ = {}): the results \
             are at that load. Try smaller steps, more increments or line search.</div>",
            fmt_sig(nl.final_load_factor / target * 100.0),
            fmt_sig(nl.final_load_factor)
        );
    }
    out.push_str("<h2>Nonlinear Static Results</h2>\n<table id=\"nonlinear-results\">\n");
    row(out, "Converged increments", &nl.converged_increments.to_string());
    row(out, "Newton iterations (total)", &nl.total_iterations.to_string());
    row(out, "Cut-backs", &nl.cutbacks.to_string());
    row(out, "Final load factor λ", &fmt_sig(nl.final_load_factor));
    row(out, "Large deformation", if nl.nonlinear_geometry { "On" } else { "Off" });
    row(out, "Max equivalent plastic strain (PEEQ)", &format!("{}%", fmt_sig(nl.max_plastic_strain * 100.0)));
    out.push_str("</table>\n");
    if !nl.history.is_empty() {
        out.push_str("<p class=\"sub\">Load factor against the largest displacement, one point per converged increment:</p>\n");
        out.push_str(&load_displacement_svg(&nl.history));
    }
    if !nl.contacts.is_empty() {
        out.push_str(
            "<h3>Contact results</h3>\n<table class=\"grid num\" id=\"contact-results\"><tr><th>Name</th><th>Closed nodes</th>\
             <th>Open nodes</th><th>Max pressure</th><th>Normal force</th><th>Max penetration</th></tr>\n",
        );
        for c in &nl.contacts {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{} N</td><td>{}</td></tr>",
                html_escape(&c.name),
                c.closed_nodes,
                c.open_nodes,
                mpa(c.max_pressure_pa),
                fmt_sig(c.normal_force_n),
                mm(c.max_penetration_m)
            );
        }
        out.push_str("</table>\n");
    }
}

/// Inline SVG line chart of the load factor λ (up) against the largest displacement in mm
/// (across), from the unloaded origin through every converged increment.
#[must_use]
pub fn load_displacement_svg(history: &[WireIncrementPoint]) -> String {
    let (w, h, left, right, top, base) = (420.0_f64, 210.0_f64, 56.0_f64, 24.0_f64, 18.0_f64, 170.0_f64);
    let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let x_max = history.iter().map(|p| finite(p.max_displacement_m) * 1e3).fold(0.0, f64::max);
    let y_max = history.iter().map(|p| finite(p.load_factor)).fold(1.0, f64::max);
    let x_span = if x_max > 0.0 { x_max } else { 1.0 };
    let x_at = |mm: f64| left + finite(mm) / x_span * (w - left - right);
    let y_at = |lf: f64| base - finite(lf) / y_max * (base - top);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Load factor against maximum displacement\" id=\"load-displacement\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>", left - 4.0, top + 4.0, fmt_sig(y_max));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0, base);
    let _ = writeln!(svg, "<text x=\"6\" y=\"{:.1}\" font-size=\"11\" transform=\"rotate(-90 6 {:.1})\">λ</text>", top + 70.0, top + 70.0);
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{} mm (max displacement)</text>",
        w - right,
        base + 16.0,
        fmt_sig(x_max)
    );
    let mut points = vec![format!("{:.1},{:.1}", x_at(0.0), y_at(0.0))];
    points.extend(history.iter().map(|p| format!("{:.1},{:.1}", x_at(p.max_displacement_m * 1e3), y_at(p.load_factor))));
    let _ = writeln!(svg, "<polyline points=\"{}\" fill=\"none\" stroke=\"#1565c0\" stroke-width=\"2\"/>", points.join(" "));
    for p in history {
        let _ = writeln!(svg, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"3\" fill=\"#1565c0\"/>", x_at(p.max_displacement_m * 1e3), y_at(p.load_factor));
    }
    svg.push_str("</svg>\n");
    svg
}

/// The mechanical Supports and Loads tables (thermal conditions are listed on their own).
fn mechanical_setup(out: &mut String, input: &HtmlReportInput<'_>, modal: bool, buckling: bool) {
    let study = input.study;
    let supports: Vec<Value> = study.constraints.iter().filter(|c| !c.is_thermal()).filter_map(|c| serde_json::to_value(c).ok()).collect();
    out.push_str("<h2>Supports</h2>\n");
    item_rows(out, input, &supports);
    out.push_str("<h2>Loads</h2>\n");
    if modal {
        out.push_str("<p class=\"sub\">A modal analysis computes free vibration: loads do not affect natural frequencies.</p>\n");
        return;
    }
    if buckling {
        out.push_str("<p class=\"sub\">The buckling preload: every load factor (λ) multiplies these loads.</p>\n");
    }
    let loads: Vec<Value> = study.loads.iter().filter(|l| !l.is_thermal()).filter_map(|l| serde_json::to_value(l).ok()).collect();
    item_rows(out, input, &loads);
}

/// Heat flux in W/m², switching to kW/m² or MW/m² for large values.
fn heat_flux(q: f64) -> String {
    let a = q.abs();
    if a >= 1e6 {
        format!("{} MW/m²", fmt_sig(q * 1e-6))
    } else if a >= 1e3 {
        format!("{} kW/m²", fmt_sig(q * 1e-3))
    } else {
        format!("{} W/m²", fmt_sig(q))
    }
}

/// The Thermal Results section: temperature range, peak heat flux, heat balance (reporting the
/// absolute residual without spurious relative-error alerts when net heat flow is negligible), and
/// per-boundary net heat transfers when reported.
fn thermal_results(
    out: &mut String,
    study: &FeaStudy,
    sum: &fx_fea_types::WireResultSummary,
    thermal: &WireThermalSummary,
    bodies: &[(String, &WireMaterial)],
) {
    let balance = thermal.heat_balance_error_rel;
    let abs_residual =
        thermal.heat_balance_abs_w.filter(|v| v.is_finite()).unwrap_or_else(|| (thermal.total_heat_in_w - thermal.total_heat_out_w).abs());
    let (class, verdict) = if thermal.heat_flow_negligible {
        ("ok", format!("No appreciable net heat flow (uniform temperature; absolute residual {} W)", fmt_sig(abs_residual)))
    } else if !balance.is_finite() || balance > 0.05 {
        ("warn", "Heat balance error is above 5%: refine the mesh or check the thermal conditions".to_owned())
    } else {
        ("ok", "Heat in and heat out balance".to_owned())
    };
    let _ = writeln!(
        out,
        "<div class=\"banner {class}\" id=\"thermal-summary\"><strong>Temperature {} to {}</strong> {}.</div>",
        celsius(thermal.min_temperature_c),
        celsius(thermal.max_temperature_c),
        html_escape(&verdict)
    );
    out.push_str("<h2>Thermal Results</h2>\n<table id=\"thermal-results\">\n");
    row(out, "Minimum temperature", &celsius(thermal.min_temperature_c));
    row(out, "Maximum temperature", &celsius(thermal.max_temperature_c));
    row(out, "Maximum heat flux", &heat_flux(thermal.max_heat_flux_w_m2));
    row(out, "Total heat in", &format!("{} W", fmt_sig(thermal.total_heat_in_w)));
    row(out, "Total heat out", &format!("{} W", fmt_sig(thermal.total_heat_out_w)));
    if thermal.heat_flow_negligible {
        row(out, "Heat balance residual", &format!("{} W (negligible net heat flow; relative error not applicable)", fmt_sig(abs_residual)));
    } else {
        row(out, "Heat balance error", &pct(balance));
        if let Some(abs_w) = thermal.heat_balance_abs_w.filter(|v| v.is_finite()) {
            row(out, "Heat balance residual (absolute)", &format!("{} W", fmt_sig(abs_w)));
        }
    }
    if let Some(t) = thermal.reference_temp_c {
        row(out, "Study reference temperature (fallback)", &celsius(t));
        if thermal.body_reference_temps_c.is_empty() {
            row(out, "Stress-free temperature", "not reported per body by this worker");
        } else {
            reference_rows(
                out,
                &effective_reference_temps(t, &thermal.body_reference_temps_c, bodies),
                bodies.len().max(thermal.body_reference_temps_c.len()) > 1,
            );
        }
    }
    if study.analysis.is_thermal() {
        row(out, "Mesh", &format!("{} nodes, {} elements ({}), {} DOFs", sum.node_count, sum.element_count, mesh_element_tag(study), sum.dof_count));
        row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    }
    out.push_str("</table>\n");
    if !thermal.boundary_heat_flows.is_empty() {
        out.push_str(
            "<h3>Net heat transfer by boundary</h3>\n<table class=\"grid num\" id=\"boundary-heat-flows\">\
             <tr><th>Boundary / Source</th><th>Net heat transfer</th><th>Direction</th></tr>\n",
        );
        for b in &thermal.boundary_heat_flows {
            let dir = if !b.net_heat_w.is_finite() {
                "—"
            } else if b.net_heat_w > 1e-12 {
                "Into solid (+)"
            } else if b.net_heat_w < -1e-12 {
                "Out of solid (−)"
            } else {
                "Negligible (~0)"
            };
            let _ = writeln!(out, "<tr><td>{}</td><td>{} W</td><td>{dir}</td></tr>", html_escape(&b.name), fmt_sig(b.net_heat_w));
        }
        out.push_str("</table>\n");
    }
}

/// The static banner and Results table (von Mises, safety factor, equilibrium).
fn static_results(out: &mut String, input: &HtmlReportInput<'_>, assessment: &SafetyAssessment) {
    let study = input.study;
    let done = input.completed;
    let sum = &done.summary;
    // Verdict banner.
    match input.convergence {
        Some(_) if assessment.status != SafetyStatus::Converged => {
            let _ = writeln!(
                out,
                "<div class=\"banner withheld\" id=\"sf-withheld\"><strong>Safety factor {}</strong>{}</div>",
                withheld_label(assessment.status),
                html_escape(&assessment.reason)
            );
        }
        Some(c) => {
            let class = if c.verdict == ConvergenceVerdict::Converged { "ok" } else { "warn" };
            let _ = writeln!(
                out,
                "<div class=\"banner {class}\"><strong>Mesh study: {}</strong> {}</div>",
                verdict_label(c.verdict),
                html_escape(&c.explanation)
            );
        }
        None if sum.nonlinear.is_some() => {
            out.push_str(
                "<div class=\"banner warn\">These stresses are from a single mesh (the mesh study does not run nonlinear \
                 studies): check them with a finer mesh before trusting a peak stress.</div>\n",
            );
        }
        None => {
            out.push_str(
                "<div class=\"banner warn\">No mesh convergence study was run: these stresses are from a single mesh and are \
                 unverified. Run the mesh study (Coarse / Medium / Fine) before trusting a peak stress.</div>\n",
            );
        }
    }

    // Results.
    out.push_str("<h2>Results</h2>\n");
    if input.convergence.is_some() {
        out.push_str(
            "<p class=\"sub\" id=\"headline-source\">Headline values below come from the <strong>Fine</strong> mesh convergence level.</p>\n",
        );
    }
    out.push_str("<table>\n");
    if input.convergence.is_some() {
        row(out, "Headline mesh level", "Fine (mesh convergence study)");
    }
    row(out, "Peak von Mises (nodal averaged)", &mpa(sum.max_von_mises_pa));
    if sum.surface_max_von_mises_pa > 0.0 {
        row(out, "Peak von Mises on the surface (nodal averaged)", &mpa(sum.surface_max_von_mises_pa));
    }
    let unavg = crate::converge::max_unaveraged_von_mises_pa(sum, done.surface_field.as_ref());
    row(out, "Peak von Mises (unaveraged, element)", &mpa(unavg));
    row(out, "Maximum displacement", &mm(sum.max_displacement_m));
    safety_rows(out, assessment);
    let sf_text = match report_factor(input) {
        crate::HeadlineSafetyFactor::Withheld => withheld_label(assessment.status).to_owned(),
        crate::HeadlineSafetyFactor::Value(sf) => format!("{} (minimum over the whole model)", fmt_sig(sf)),
        crate::HeadlineSafetyFactor::None => {
            let missing = crate::missing_strength_bodies(sum);
            if !missing.is_empty() {
                let noun = if missing.len() == 1 { "body" } else { "bodies" };
                format!("— (withheld: missing yield strength for stressed {noun}: {})", missing.join(", "))
            } else if sum.max_von_mises_pa.is_finite() && sum.max_von_mises_pa <= 0.0 {
                "— (zero stress)".to_owned()
            } else if sum.body_summaries.is_empty() && !input.material.yield_pa.is_some_and(|y| y.is_finite() && y > 0.0) {
                "— (no yield strength)".to_owned()
            } else {
                "— (no complete safety factor available)".to_owned()
            }
        }
    };
    row(out, "Safety factor", &sf_text);
    row(out, "Applied force", &vec3(sum.applied_force_n, "N"));
    row(out, "Reaction force", &vec3(sum.reaction_force_n, "N"));
    row(out, "Equilibrium error (relative)", &format!("{:.3e}", sum.equilibrium_error_rel));
    if let Some(res_n) = sum.equilibrium_force_residual_n.filter(|v| v.is_finite()) {
        let scale_note =
            sum.equilibrium_force_scale_n.filter(|v| v.is_finite()).map_or_else(String::new, |s| format!(" (gross load scale {} N)", fmt_sig(s)));
        row(out, "Force equilibrium residual", &format!("{} N{scale_note}", fmt_sig(res_n)));
    }
    if sum.moment_equilibrium_error_rel.is_some() || sum.moment_equilibrium_residual_n_m.is_some() {
        let mut parts = Vec::new();
        if let Some(rel) = sum.moment_equilibrium_error_rel.filter(|v| v.is_finite()) {
            parts.push(format!("{rel:.3e} relative"));
        }
        if let Some(res) = sum.moment_equilibrium_residual_n_m.filter(|v| v.is_finite()) {
            parts.push(format!("{} N·m residual", fmt_sig(res)));
        }
        if !parts.is_empty() {
            row(out, "Moment equilibrium", &parts.join(" / "));
        }
    }
    row(out, "Strain energy", &format!("{} J", fmt_sig(sum.strain_energy_j)));
    row(
        out,
        "Mesh",
        &format!(
            "{} nodes, {} elements ({}), {} DOFs, {} equations",
            sum.node_count,
            sum.element_count,
            mesh_element_tag(study),
            sum.dof_count,
            sum.equation_count
        ),
    );
    row(out, "Mesh volume", &format!("{} mm³", fmt_sig(sum.mesh_volume_m3 * 1e9)));
    if let Some(err) = sum.cad_volume_error_rel {
        row(out, "Volume error against CAD (relative)", &format!("{err:.3e}"));
    }
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
}

/// The label of face `r` in a multi-body report: `Body :: face`.
fn face_ref_label(input: &HtmlReportInput<'_>, r: &fx_fea_types::WireFaceRef) -> String {
    let index = usize::try_from(r.body).unwrap_or(usize::MAX);
    let body = input.completed.bodies.get(index).cloned().unwrap_or_else(|| crate::assembly::study_body_label(input.study, index));
    format!("{body} :: {}", r.face)
}

/// Structural result columns available in the multi-body summary table for the active analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyStructuralColumns {
    /// No per-body stress, displacement or safety factor (pure thermal, CFD, topology, modal, buckling).
    None,
    /// Standard static / thermal-stress / nonlinear / drop-test columns: Peak Stress, Max Disp, Min SF.
    Standard,
    /// Random vibration (PSD): 3σ Gaussian peak stress, displacement and safety factor.
    Psd3Sigma,
    /// Harmonic frequency response: peak displacement amplitude at resonance (plus stress amplitude /
    /// safety factor only when a worker actually computes non-zero harmonic stress).
    Harmonic { has_stress: bool, has_sf: bool },
}

/// Select the per-body structural columns from the active result type and computed field
/// availability (never hiding PSD results behind an auxiliary modal basis, and never showing
/// phantom zero stresses for harmonic response).
fn body_structural_columns(study: &FeaStudy, sum: &fx_fea_types::WireResultSummary) -> BodyStructuralColumns {
    if sum.cfd.is_some() || study.analysis.is_cfd() || sum.topology.is_some() || study.analysis.is_topology() {
        return BodyStructuralColumns::None;
    }
    if sum.drop_test.is_some() || study.analysis.is_drop_test() {
        return BodyStructuralColumns::Standard;
    }
    if sum.psd.is_some() || study.analysis.is_random_vibration() {
        return BodyStructuralColumns::Psd3Sigma;
    }
    if sum.transient_thermal.is_some() || study.analysis.is_transient_thermal() || study.analysis.is_thermal() {
        return BodyStructuralColumns::None;
    }
    if sum.harmonic.is_some() || study.analysis.is_harmonic() {
        let has_stress = (sum.max_von_mises_pa.is_finite() && sum.max_von_mises_pa > 0.0)
            || sum.body_summaries.iter().any(|b| b.max_von_mises_pa.is_finite() && b.max_von_mises_pa > 0.0);
        let has_sf = has_stress && sum.body_summaries.iter().any(|b| b.min_safety_factor.is_some_and(|v| v.is_finite() && v > 0.0));
        return BodyStructuralColumns::Harmonic { has_stress, has_sf };
    }
    if sum.buckling.is_some() || study.analysis.is_buckle() || sum.modal.is_some() || study.analysis.is_modal() {
        // Modal and buckling studies compute normalized mode shapes, not per-body physical stress
        // or displacement: omit those columns rather than printing misleading zeros.
        return BodyStructuralColumns::None;
    }
    if study.analysis.uses_structural() { BodyStructuralColumns::Standard } else { BodyStructuralColumns::None }
}

/// The per-body summary and bonded-tie tables of a multi-body result (nothing for one body).
fn body_tables(out: &mut String, input: &HtmlReportInput<'_>, assessment: &SafetyAssessment) {
    let sum = &input.completed.summary;
    if !sum.body_summaries.is_empty() {
        let cols = body_structural_columns(input.study, sum);
        let temperatures = input.study.analysis.uses_thermal() || sum.body_summaries.iter().any(|b| b.max_temperature_c.is_some());
        let single_drop = input.convergence.is_none()
            && sum.drop_test.as_ref().is_some_and(|d| d.floor_contact_detected)
            && assessment.status == SafetyStatus::Diagnostic
            && assessment.diagnostic_safety_factor.is_some();
        let has_sf_column =
            matches!(cols, BodyStructuralColumns::Standard | BodyStructuralColumns::Psd3Sigma | BodyStructuralColumns::Harmonic { has_sf: true, .. });
        let sf_withheld = has_sf_column
            && !single_drop
            && (input.study.analysis.is_drop_test()
                || sum.drop_test.is_some()
                || !matches!(assessment.status, SafetyStatus::Converged | SafetyStatus::Diagnostic));
        out.push_str("<h2>Bodies</h2>\n");
        out.push_str("<table class=\"grid num\" id=\"body-table\"><tr><th>Body</th><th>Material</th><th>Nodes</th><th>Elements</th>");
        if temperatures {
            out.push_str("<th>Min T</th><th>Max T</th>");
        }
        match cols {
            BodyStructuralColumns::None => {}
            BodyStructuralColumns::Standard if single_drop => out.push_str("<th>Peak Stress</th><th>Max Disp</th><th>Diagnostic Min SF</th>"),
            BodyStructuralColumns::Standard => out.push_str("<th>Peak Stress</th><th>Max Disp</th><th>Min SF</th>"),
            BodyStructuralColumns::Psd3Sigma => out.push_str("<th>Peak Stress (3σ)</th><th>Max Disp (3σ)</th><th>Min SF (3σ)</th>"),
            BodyStructuralColumns::Harmonic { has_stress, has_sf } => {
                if has_stress {
                    out.push_str("<th>Peak Stress Amplitude</th>");
                }
                out.push_str("<th>Max Disp Amplitude</th>");
                if has_sf {
                    out.push_str("<th>Min SF</th>");
                }
            }
        }
        out.push_str("</tr>\n");
        for body in &sum.body_summaries {
            let material = input.body_materials.iter().enumerate().find(|(_, (name, _, _))| *name == body.id).map_or_else(
                || "—".to_owned(),
                |(idx, (_, m, from_cad))| {
                    if *from_cad {
                        format!("{} (CAD)", m.name)
                    } else if input.study.bodies.get(idx).is_some_and(|sb| sb.use_cad_material) {
                        format!("{} (fallback)", m.name)
                    } else {
                        m.name.clone()
                    }
                },
            );
            let sf = if sf_withheld {
                if body.min_safety_factor.is_some() || body.max_von_mises_pa > 0.0 {
                    body_withheld_label(assessment.status).to_owned()
                } else {
                    "—".to_owned()
                }
            } else {
                body.min_safety_factor.filter(|v| v.is_finite() && *v > 0.0).map_or_else(
                    || "—".to_owned(),
                    |v| {
                        if single_drop { format!("{} (diagnostic only)", fmt_sig(v)) } else { fmt_sig(v) }
                    },
                )
            };
            let _ = write!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td>",
                html_escape(&body.id),
                html_escape(&material),
                body.node_count,
                body.element_count
            );
            if temperatures {
                let t = |v: Option<f64>| v.map_or_else(|| "—".to_owned(), celsius);
                let _ = write!(out, "<td>{}</td><td>{}</td>", t(body.min_temperature_c), t(body.max_temperature_c));
            }
            match cols {
                BodyStructuralColumns::None => {}
                BodyStructuralColumns::Standard | BodyStructuralColumns::Psd3Sigma => {
                    let _ =
                        write!(out, "<td>{}</td><td>{}</td><td>{}</td>", mpa(body.max_von_mises_pa), mm(body.max_displacement_m), html_escape(&sf));
                }
                BodyStructuralColumns::Harmonic { has_stress, has_sf } => {
                    if has_stress {
                        let _ = write!(out, "<td>{}</td>", mpa(body.max_von_mises_pa));
                    }
                    let _ = write!(out, "<td>{}</td>", mm(body.max_displacement_m));
                    if has_sf {
                        let _ = write!(out, "<td>{}</td>", html_escape(&sf));
                    }
                }
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</table>\n");
        if sf_withheld {
            let _ = writeln!(
                out,
                "<p class=\"sub\" id=\"body-sf-withheld-note\">Per-body safety factors are withheld. {}</p>",
                html_escape(&assessment.reason)
            );
        } else if assessment.status == SafetyStatus::Diagnostic && has_sf_column {
            out.push_str("<p class=\"sub\">Per-body safety factors are diagnostic estimates only.</p>\n");
        }
        match cols {
            BodyStructuralColumns::Psd3Sigma => {
                out.push_str(
                    "<p class=\"sub\" id=\"body-psd-note\">Per-body random-vibration stress, displacement and safety factor values are 3σ \
                     (3 × RMS) Gaussian peak estimates from modal superposition (1σ RMS values are one third of 3σ).</p>\n",
                );
            }
            BodyStructuralColumns::Harmonic { has_stress: false, .. } => {
                out.push_str(
                    "<p class=\"sub\" id=\"body-harmonic-note\">Harmonic response reports per-body displacement amplitude at the peak \
                     frequency; stress and safety factor are not computed.</p>\n",
                );
            }
            _ => {}
        }
    }
    let ties = &input.study.ties;
    if !ties.is_empty() {
        out.push_str("<h2>Bonded Ties</h2>\n");
        out.push_str(
            "<table class=\"grid\" id=\"tie-table\"><tr><th>Tie Name</th><th>Main Faces</th><th>Secondary Faces</th><th>Tolerance</th></tr>\n",
        );
        for tie in ties {
            let main: Vec<String> = tie.main.iter().map(|r| face_ref_label(input, r)).collect();
            let secondary: Vec<String> = tie.secondary.iter().map(|r| face_ref_label(input, r)).collect();
            let tolerance = tie.position_tolerance_m.map_or_else(|| "default".to_owned(), mm);
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&tie.name),
                html_escape(&main.join(", ")),
                html_escape(&secondary.join(", ")),
                html_escape(&tolerance)
            );
        }
        out.push_str("</table>\n");
    }
}

/// A mode's percentage of the total mass along one axis.
fn pct(ratio: f64) -> String {
    if ratio.is_finite() { format!("{:.1}%", ratio * 100.0) } else { "—".to_owned() }
}

/// The modal banner, mass summary, natural-frequency table and frequency chart.
fn modal_results(out: &mut String, study: &FeaStudy, sum: &fx_fea_types::WireResultSummary, modal: &WireModalSummary) {
    let (min_filter, max_filter) = match &study.analysis {
        WireAnalysisType::Modal { min_hz, max_hz, .. } => (min_hz.filter(|f| f.is_finite()), max_hz.filter(|f| f.is_finite())),
        _ => (None, None),
    };
    let elastic = modal.modes.iter().filter(|m| !m.is_rigid_body).count();
    let first_elastic = modal.modes.iter().find(|m| !m.is_rigid_body);
    let headline_detail = match first_elastic {
        None => " No elastic mode was found in the requested range.".to_owned(),
        Some(m) => match (min_filter, max_filter) {
            (Some(lo), Some(hi)) => format!(
                " First mode in [{}, {} Hz]: {} Hz (mode {}; lower modes below {} Hz are excluded by the frequency filter).",
                fmt_sig(lo),
                fmt_sig(hi),
                fmt_sig(m.frequency_hz),
                m.mode_number,
                fmt_sig(lo)
            ),
            (Some(lo), None) => format!(
                " First mode in requested range (≥ {} Hz): {} Hz (mode {}; lower modes below {} Hz are excluded by the frequency filter).",
                fmt_sig(lo),
                fmt_sig(m.frequency_hz),
                m.mode_number,
                fmt_sig(lo)
            ),
            (None, Some(hi)) => {
                format!(" First mode in requested range (≤ {} Hz): {} Hz (mode {}).", fmt_sig(hi), fmt_sig(m.frequency_hz), m.mode_number)
            }
            (None, None) => format!(" First elastic natural frequency: {} Hz (mode {}).", fmt_sig(m.frequency_hz), m.mode_number),
        },
    };
    let _ = writeln!(
        out,
        "<div class=\"banner ok\" id=\"modal-summary\"><strong>{} mode{} extracted</strong>{}</div>",
        modal.modes.len(),
        if modal.modes.len() == 1 { "" } else { "s" },
        html_escape(&headline_detail)
    );
    out.push_str("<h2>Modal Analysis Results</h2>\n<table>\n");
    match (min_filter, max_filter) {
        (Some(lo), Some(hi)) => {
            row(out, "Requested frequency range", &format!("[{}, {} Hz] (modes below {} Hz excluded)", fmt_sig(lo), fmt_sig(hi), fmt_sig(lo)))
        }
        (Some(lo), None) => row(out, "Requested frequency range", &format!("≥ {} Hz (lower modes excluded)", fmt_sig(lo))),
        (None, Some(hi)) => row(out, "Requested frequency range", &format!("≤ {} Hz", fmt_sig(hi))),
        (None, None) => {}
    }
    row(out, "Total mass", &format!("{} kg", fmt_sig(modal.total_mass_kg)));
    let com = modal.center_of_mass_m;
    row(out, "Centre of mass", &vec3([com[0] * 1e3, com[1] * 1e3, com[2] * 1e3], "mm"));
    row(out, "Modes (elastic / rigid-body)", &format!("{elastic} / {}", modal.rigid_body_mode_count));
    let cum = modal.cumulative_mass_ratio;
    row(out, "Cumulative effective mass (X / Y / Z)", &format!("{} / {} / {}", pct(cum[0]), pct(cum[1]), pct(cum[2])));
    row(out, "Mesh", &format!("{} nodes, {} elements ({}), {} DOFs", sum.node_count, sum.element_count, mesh_element_tag(study), sum.dof_count));
    row(out, "Mesh volume", &format!("{} mm³", fmt_sig(sum.mesh_volume_m3 * 1e9)));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if modal.rigid_body_mode_count > 0 {
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"rigid-body-note\">{} rigid-body mode{} (near 0 Hz): the body is free to move without \
             deforming in {} direction{}. This is expected for a free-free study; add supports to remove them.</div>",
            modal.rigid_body_mode_count,
            if modal.rigid_body_mode_count == 1 { "" } else { "s" },
            modal.rigid_body_mode_count,
            if modal.rigid_body_mode_count == 1 { "" } else { "s" }
        );
    }
    if cum.iter().any(|c| c.is_finite() && *c < 0.8) && elastic > 0 {
        if let Some(lo) = min_filter {
            let _ = writeln!(
                out,
                "<p class=\"sub\" id=\"modal-participation-note\">Cumulative effective mass covers only the modes inside the requested \
                 frequency window (≥ {} Hz): lower elastic and rigid-body modes below {} Hz are excluded by the frequency filter (for a \
                 free-free model, translational mass participation sits in the excluded rigid-body modes). Clear or lower the minimum \
                 frequency filter to inspect full modal mass participation.</p>",
                html_escape(&fmt_sig(lo)),
                html_escape(&fmt_sig(lo))
            );
        } else {
            out.push_str(
                "<p class=\"sub\">Less than 80% of the mass participates along at least one axis: extract more modes if the \
                 response along that axis matters.</p>\n",
            );
        }
    }

    out.push_str("<h2>Natural Frequencies</h2>\n");
    if modal.modes.is_empty() {
        out.push_str("<p class=\"sub\">None.</p>\n");
        return;
    }
    out.push_str(
        "<table class=\"grid num\" id=\"mode-table\"><tr><th>Mode #</th><th>Frequency (Hz)</th><th>Kind</th><th>Eff. Mass X %</th>\
         <th>Eff. Mass Y %</th><th>Eff. Mass Z %</th><th>Participation X</th><th>Participation Y</th><th>Participation Z</th></tr>\n",
    );
    for m in &modal.modes {
        let badge = if m.is_rigid_body { "<span class=\"badge rigid\">Rigid</span>" } else { "<span class=\"badge elastic\">Elastic</span>" };
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{badge}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            m.mode_number,
            fmt_sig(m.frequency_hz),
            pct(m.effective_mass_ratio[0]),
            pct(m.effective_mass_ratio[1]),
            pct(m.effective_mass_ratio[2]),
            fmt_sig(m.participation[0]),
            fmt_sig(m.participation[1]),
            fmt_sig(m.participation[2])
        );
    }
    out.push_str("</table>\n<p class=\"sub\">Natural frequency by mode:</p>\n");
    out.push_str(&mode_frequency_svg(&modal.modes));
}

/// The status badge class and label of one buckling load factor; `limited` is the same with
/// yielding allowed for.
fn load_factor_status(lambda: f64, limited: f64) -> (&'static str, &'static str) {
    if !lambda.is_finite() || lambda <= 1.0 {
        ("critical", "Buckles at or below load")
    } else if limited <= 1.0 {
        ("critical", "Yields at or below load")
    } else if limited < 2.0 {
        ("caution", "Low margin")
    } else {
        ("margin", "Margin")
    }
}

/// `v` with three significant digits, for a rough value.
fn fmt_rough(v: f64) -> String {
    fmt_sig(format!("{v:.2e}").parse().unwrap_or(v))
}

/// The upper-bound caution banner, BLF₁ headline, buckling-mode table and load-factor chart.
fn buckling_results(out: &mut String, study: &FeaStudy, sum: &fx_fea_types::WireResultSummary, buckling: &WireBucklingSummary) {
    let warning = if buckling.conservative_warning.trim().is_empty() {
        "Linear buckling assumes perfect geometry and elastic material: real structures with imperfections usually buckle at a lower load."
    } else {
        buckling.conservative_warning.as_str()
    };
    let _ = writeln!(
        out,
        "<div class=\"banner warn\" id=\"buckling-conservative-warning\"><strong>Upper bound, not a safe load</strong> {}</div>",
        html_escape(warning)
    );
    match buckling.modes.first() {
        Some(first) if !first.load_factor.is_finite() || first.load_factor <= 1.0 => {
            let _ = writeln!(
                out,
                "<div class=\"banner withheld\" id=\"blf-headline\"><strong>Critical buckling load factor BLF₁ = {}</strong>The part buckles at or \
                 below the applied preload (λ ≤ 1). Reduce the loads or stiffen the part.</div>",
                fmt_sig(first.load_factor)
            );
        }
        Some(first) => {
            let limited = buckling.limited_by_yielding(first.load_factor);
            let class = match limited {
                l if l <= 1.0 => "withheld",
                l if l < 2.0 => "warn",
                _ => "ok",
            };
            let yielding = if limited < first.load_factor {
                format!(" With yielding allowed for, expect about {} instead (a rough estimate).", fmt_rough(limited))
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "<div class=\"banner {class}\" id=\"blf-headline\"><strong>Critical buckling load factor BLF₁ = {}</strong> The applied loads \
                 would have to be multiplied by {} to reach the first (linear) buckling load.{yielding}</div>",
                fmt_sig(first.load_factor),
                fmt_sig(first.load_factor)
            );
        }
        None => {
            out.push_str(
                "<div class=\"banner ok\" id=\"blf-headline\"><strong>No positive buckling load factor was found</strong> The applied \
                 loads do not buckle the part in the requested range (for example a part in tension, or one with pressure inside).</div>\n",
            );
        }
    }

    out.push_str("<h2>Linear Buckling Results</h2>\n<table>\n");
    row(out, "Positive buckling modes", &buckling.modes.len().to_string());
    if let Some(stress) = buckling.critical_stress_pa {
        let share = buckling.critical_stress_to_yield.map(|r| format!(" ({}% of the yield strength)", fmt_rough(100.0 * r)));
        row(out, "Stress where it buckles, at BLF₁", &format!("{} MPa{}", fmt_rough(stress * 1e-6), share.unwrap_or_default()));
    }
    if let Some(limited) = buckling.load_factor_with_yielding {
        row(out, "BLF₁ with yielding allowed for (rough)", &fmt_rough(limited));
    }
    if let Some(shift) = buckling.shift {
        row(out, "Load-factor shift", &fmt_sig(shift));
    }
    if let Some(below) = buckling.below_shift {
        row(out, "Load factors below the shift", &below.to_string());
    }
    row(out, "Mesh", &format!("{} nodes, {} elements ({}), {} DOFs", sum.node_count, sum.element_count, mesh_element_tag(study), sum.dof_count));
    row(out, "Mesh volume", &format!("{} mm³", fmt_sig(sum.mesh_volume_m3 * 1e9)));
    row(out, "Mesh / solve time", &format!("{} ms / {} ms", sum.mesh_elapsed_ms, sum.solve_elapsed_ms));
    out.push_str("</table>\n");
    if !buckling.negative_load_factors.is_empty() {
        let list: Vec<String> = buckling.negative_load_factors.iter().map(|l| fmt_sig(*l)).collect();
        let _ = writeln!(
            out,
            "<div class=\"banner warn\" id=\"negative-load-factors\">Negative load factors ({}): the part would buckle if the loads were \
             reversed, at the magnitude shown.</div>",
            html_escape(&list.join(", "))
        );
    }

    out.push_str("<h2>Buckling Modes</h2>\n");
    if buckling.modes.is_empty() {
        out.push_str("<p class=\"sub\">None.</p>\n");
        return;
    }
    out.push_str("<table class=\"grid num\" id=\"buckling-mode-table\"><tr><th>Mode #</th><th>Load Factor (λ)</th><th>Status</th></tr>\n");
    for m in &buckling.modes {
        let (class, label) = load_factor_status(m.load_factor, buckling.limited_by_yielding(m.load_factor));
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td><span class=\"badge {class}\">{label}</span></td></tr>",
            m.mode_number,
            fmt_sig(m.load_factor)
        );
    }
    out.push_str("</table>\n<p class=\"sub\">Buckling load factor by mode (the dashed line is λ = 1, the applied load):</p>\n");
    out.push_str(&buckling_load_factor_svg(buckling));
}

/// Inline SVG bar chart of buckling load factors, coloured like the table, with a dashed line at λ = 1.
#[must_use]
pub fn buckling_load_factor_svg(buckling: &WireBucklingSummary) -> String {
    let modes = &buckling.modes;
    let (w, h, left, right, top, base) = (480.0_f64, 190.0_f64, 56.0_f64, 16.0_f64, 18.0_f64, 150.0_f64);
    let finite = |l: f64| if l.is_finite() { l.max(0.0) } else { 0.0 };
    let peak = modes.iter().map(|m| finite(m.load_factor)).fold(1.0_f64, f64::max);
    let n = modes.len().max(1) as f64;
    let slot = (w - left - right) / n;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Buckling load factor by mode\" id=\"buckling-load-factor-chart\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>", left - 4.0, top + 4.0, fmt_sig(peak));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{base:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0);
    let _ = writeln!(svg, "<text x=\"6\" y=\"{:.1}\" font-size=\"11\" transform=\"rotate(-90 6 {:.1})\">λ</text>", top + 60.0, top + 60.0);
    for (i, m) in modes.iter().enumerate() {
        let lambda = finite(m.load_factor);
        let bar_h = (lambda / peak) * (base - top);
        let x = left + slot * i as f64 + slot * 0.15;
        let bw = slot * 0.7;
        let fill = match load_factor_status(m.load_factor, buckling.limited_by_yielding(m.load_factor)).0 {
            "critical" => "#c62828",
            "caution" => "#c77700",
            _ => "#1565c0",
        };
        let _ = writeln!(svg, "<rect x=\"{x:.1}\" y=\"{:.1}\" width=\"{bw:.1}\" height=\"{bar_h:.1}\" fill=\"{fill}\"/>", base - bar_h);
        let cx = x + bw / 2.0;
        if modes.len() <= 24 {
            let _ = writeln!(
                svg,
                "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"10\" text-anchor=\"middle\">{}</text>",
                base - bar_h - 4.0,
                fmt_sig(m.load_factor)
            );
        }
        let _ = writeln!(
            svg,
            "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\" fill=\"#3b4456\">{}</text>",
            base + 16.0,
            m.mode_number
        );
    }
    let unit_y = base - (1.0 / peak) * (base - top);
    let _ =
        writeln!(svg, "<line x1=\"{left}\" y1=\"{unit_y:.1}\" x2=\"{}\" y2=\"{unit_y:.1}\" stroke=\"#c62828\" stroke-dasharray=\"4 3\"/>", w - right);
    svg.push_str("</svg>\n");
    svg
}

/// Inline SVG bar chart of mode frequencies (rigid-body modes in grey).
#[must_use]
pub fn mode_frequency_svg(modes: &[WireModeInfo]) -> String {
    let (w, h, left, right, top, base) = (480.0_f64, 190.0_f64, 56.0_f64, 16.0_f64, 18.0_f64, 150.0_f64);
    let peak = modes.iter().map(|m| m.frequency_hz).filter(|f| f.is_finite()).fold(0.0_f64, f64::max).max(1e-9);
    let n = modes.len().max(1) as f64;
    let slot = (w - left - right) / n;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
         aria-label=\"Natural frequency by mode\" id=\"mode-frequency-chart\">\n"
    );
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{base}\" x2=\"{}\" y2=\"{base}\" stroke=\"#8a93a6\"/>", w - right);
    let _ = writeln!(svg, "<line x1=\"{left}\" y1=\"{top}\" x2=\"{left}\" y2=\"{base}\" stroke=\"#8a93a6\"/>");
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"end\">{}</text>", left - 4.0, top + 4.0, fmt_sig(peak));
    let _ = writeln!(svg, "<text x=\"{:.1}\" y=\"{base:.1}\" font-size=\"11\" text-anchor=\"end\">0</text>", left - 4.0);
    let _ = writeln!(svg, "<text x=\"6\" y=\"{:.1}\" font-size=\"11\" transform=\"rotate(-90 6 {:.1})\">Hz</text>", top + 60.0, top + 60.0);
    for (i, m) in modes.iter().enumerate() {
        let f = if m.frequency_hz.is_finite() { m.frequency_hz.max(0.0) } else { 0.0 };
        let bar_h = (f / peak) * (base - top);
        let x = left + slot * i as f64 + slot * 0.15;
        let bw = slot * 0.7;
        let fill = if m.is_rigid_body { "#9aa3b5" } else { "#1565c0" };
        let _ = writeln!(svg, "<rect x=\"{x:.1}\" y=\"{:.1}\" width=\"{bw:.1}\" height=\"{bar_h:.1}\" fill=\"{fill}\"/>", base - bar_h);
        let cx = x + bw / 2.0;
        if modes.len() <= 24 {
            let _ =
                writeln!(svg, "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"10\" text-anchor=\"middle\">{}</text>", base - bar_h - 4.0, fmt_sig(f));
        }
        let _ = writeln!(
            svg,
            "<text x=\"{cx:.1}\" y=\"{:.1}\" font-size=\"11\" text-anchor=\"middle\" fill=\"#3b4456\">{}</text>",
            base + 16.0,
            m.mode_number
        );
    }
    svg.push_str("</svg>\n");
    svg
}

/// Render the report and write it to `path` (folders made as needed); returns the bytes written.
///
/// # Errors
/// The file could not be written.
pub fn write_html_report(input: &HtmlReportInput<'_>, path: &Path) -> Result<usize, String> {
    write_html_report_with_meta(input, &ReportMeta::default(), path)
}

/// Render the report with optional [`ReportMeta`] and write it to `path`; returns bytes written.
///
/// # Errors
/// The file could not be written.
pub fn write_html_report_with_meta(input: &HtmlReportInput<'_>, meta: &ReportMeta, path: &Path) -> Result<usize, String> {
    let html = render_html_report_with_meta(input, meta);
    crate::exports::publish(None, Some(path), &input.study.id, &input.completed.staleness.solve_hash, "html", html.as_bytes())?;
    Ok(html.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{
        ConvergenceLevel, StalenessKeys, WireConstraint, WireLimits, WireLoad, WireMeshSettings, WireResultSummary, WireStressJumpStats,
    };

    fn study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "bracket".into(),
            name: "Bracket <load> & \"test\"".into(),
            body: "Body".into(),
            material: WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: Some(7850.0),
                yield_pa: Some(250e6),
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: WireMeshSettings::default(),
            constraints: vec![WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp<script>".into(), face_names: vec!["F1:-x".into()] }],
            loads: vec![WireLoad::ForceOnFaces {
                face_refs: Vec::new(),
                name: "Pull".into(),
                face_names: vec!["F1:+x".into()],
                force_n: [1000.0, 0.0, 0.0],
            }],
            limits: WireLimits::default(),
            use_cad_material: true,
            analysis: fx_fea_types::WireAnalysisType::Static,
        }
    }

    fn completed() -> CompletedSolve {
        let summary: WireResultSummary = serde_json::from_value(serde_json::json!({"protocol_version":2,"job_id":"solve-hash-4",
            "study_id":"bracket","node_count":1200,"element_count":600,"dof_count":3600,"equation_count":3500,"factor_entries":9,
            "mesh_volume_m3":1e-5,"cad_volume_error_rel":1e-6,"min_scaled_jacobian":0.42,"straightened_edges":0,"unsnapped_vertices":0,
            "max_displacement_m":5e-6,"max_von_mises_pa":120e6,"min_safety_factor":2.08,"applied_force_n":[1000.0,0.0,0.0],
            "reaction_force_n":[-1000.0,0.0,0.0],"equilibrium_error_rel":1e-12,"strain_energy_j":0.0025,"mesh_elapsed_ms":40,
            "solve_elapsed_ms":15,"warnings":["Thin wall <2 elements>"],"worker_fingerprint":"p2:0.3.0:abc:def",
            "mesh_quality":{"min_scaled_jacobian":0.42,"mean_scaled_jacobian":0.83,"min_dihedral_deg":11.0,"max_dihedral_deg":158.0,
                "min_radius_ratio":0.3,"sliver_count":1,"inadmissible_count":0,"jacobian_bins":[0,2,40,200,358]}}))
        .unwrap();
        CompletedSolve {
            volume_field: None,
            bodies: vec!["Body".into()],
            study_id: "bracket".into(),
            body: "Body".into(),
            cached: true,
            staleness: StalenessKeys {
                geometry_hash: "geo-hash-1".into(),
                mesh_hash: "mesh-hash-2".into(),
                stiffness_hash: "stiff-hash-3".into(),
                solve_hash: "solve-hash-4".into(),
            },
            inferred_face_warnings: vec!["Pull: bound to inferred face".into()],
            summary: WireResultSummary {
                notes: Vec::new(),
                displacement_requires_review: None,
                stress_requires_review: false,
                stress_jump: Some(WireStressJumpStats {
                    max_jump_pa: 30e6,
                    max_jump_rel: 0.25,
                    rms_jump_rel: 0.04,
                    max_jump_pos_m: [0.0, 0.01, 0.0],
                    max_jump_faces: vec!["F1:+y".into()],
                    max_unaveraged_von_mises_pa: 150e6,
                }),
                ..summary
            },
            surface_field: None,
        }
    }

    fn report(verdict: ConvergenceVerdict, withheld: bool) -> ConvergenceReport {
        let level = |label: &str, target_size_m, count, s: f64| ConvergenceLevel {
            label: label.into(),
            target_size_m,
            element_count: count,
            node_count: count * 2,
            dof_count: count * 6,
            max_displacement_m: 5e-6,
            tracked_von_mises_pa: s,
            global_max_von_mises_pa: s,
            max_unaveraged_von_mises_pa: s,
            stress_jump_rel: 0.2,
            min_scaled_jacobian: 0.4,
            solve_hash: label.into(),
            elapsed_ms: 10,
            warnings: Vec::new(),
            stress_requires_review: false,
            displacement_requires_review: None,
        };
        let [coarse, medium, fine] = match verdict {
            ConvergenceVerdict::Converged => [115e6, 118e6, 120e6],
            ConvergenceVerdict::Refining => [135e6, 110e6, 120e6],
            ConvergenceVerdict::ProbablySingular => [100e6, 140e6, 182e6],
        };
        ConvergenceReport {
            impact: None,
            study_id: "bracket".into(),
            body: "Body".into(),
            tracked_target: Some("face F1:<corner>".into()),
            levels: vec![level("Coarse", 0.003, 100, coarse), level("Medium", 0.002, 250, medium), level("Fine", 0.0013, 600, fine)],
            disp_change_rel: 0.002,
            stress_change_rel: (fine - medium) / fine,
            verdict,
            safety_factor_withheld: withheld,
            safety_factor: (!withheld).then_some(1.37),
            explanation: "Stress at <corner>".into(),
        }
    }

    fn input<'a>(st: &'a FeaStudy, done: &'a CompletedSolve, conv: Option<&'a ConvergenceReport>, info: &'a WireWorkerInfo) -> HtmlReportInput<'a> {
        HtmlReportInput {
            body_materials: &[],
            solidcraft_version: "9.9.9",
            worker_info: Some(info),
            study: st,
            material: &st.material,
            material_from_cad: true,
            completed: done,
            convergence: conv,
            screenshot_png: None,
        }
    }

    fn info() -> WireWorkerInfo {
        WireWorkerInfo {
            protocol_version: PROTOCOL_VERSION,
            worker_version: "0.3.0".into(),
            worker_git_rev: "abc".into(),
            fieldcraft_rev: "def".into(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn report_carries_full_reproducibility_metadata_and_no_external_links() {
        let (st, done, info) = (study(), completed(), info());
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.starts_with("<!DOCTYPE html>") && html.trim_end().ends_with("</html>"));
        for needle in [
            "9.9.9",
            "0.3.0",
            "p2:0.3.0:abc:def",
            "geo-hash-1",
            "mesh-hash-2",
            "stiff-hash-3",
            "solve-hash-4",
            "CAD body material",
            "Steel",
            "Peak von Mises (nodal averaged)",
            "120 MPa",
            "Peak von Mises (unaveraged, element)",
            "150 MPa",
            "Reaction force",
            "Stress-jump error indicator",
            "25.0%",
            "F1:+y",
            "Scaled Jacobian (min / mean)",
            "<svg",
            "No mesh convergence study was run",
            "2.08",
        ] {
            assert!(html.contains(needle), "report lacks `{needle}`");
        }
        for banned in ["http://", "https://", "<script", "<link", "src=\"//"] {
            let hits = html.matches(banned).count();
            let allowed = if banned == "http://" { html.matches("http://www.w3.org/2000/svg").count() } else { 0 };
            assert_eq!(hits, allowed, "the report must be self-contained: found `{banned}`");
        }
        assert!(!html.contains("WITHHELD"));
        // A study that followed CAD but solved with its fallback says so; its own material is an override.
        for (use_cad, expect) in [(true, "Fallback: the CAD body has no material"), (false, "Study override")] {
            let st = FeaStudy { use_cad_material: use_cad, ..study() };
            let html = render_html_report(&HtmlReportInput { material_from_cad: false, ..input(&st, &done, None, &info) });
            assert!(html.contains(expect), "report lacks `{expect}`");
        }
    }

    #[test]
    fn multibody_report_lists_every_body_and_bonded_tie() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireBodySummary, WireFaceRef, WireTie};
        let key = |path: u64| FeaBodyKey { definition: "Block".into(), occurrence_path: vec![path] };
        let mut st = study();
        st.bodies = vec![
            FeaStudyBody { shell: None, key: key(2), label: "Block".into(), use_cad_material: false, material: None, mesh: None },
            FeaStudyBody { shell: None, key: key(4), label: "Block (Part:2)".into(), use_cad_material: true, material: None, mesh: None },
        ];
        st.ties = vec![WireTie {
            name: "Glue <seam>".into(),
            main: vec![WireFaceRef { body: 0, face: "F1:+y".into() }],
            secondary: vec![WireFaceRef { body: 1, face: "F1:-y".into() }],
            position_tolerance_m: Some(1e-4),
        }];
        let mut done = completed();
        done.bodies = vec!["Block".into(), "Block (Part:2)".into()];
        let body = |id: &str, stress: f64, sf: Option<f64>| WireBodySummary {
            id: id.into(),
            node_count: 600,
            element_count: 300,
            max_displacement_m: 2e-6,
            max_von_mises_pa: stress,
            min_safety_factor: sf,
            min_temperature_c: None,
            max_temperature_c: None,
        };
        done.summary.body_summaries = vec![body("Block", 120e6, Some(2.08)), body("Block (Part:2)", 80e6, None)];
        let aluminium = WireMaterial {
            hardening_modulus_pa: None,
            specific_heat_j_kg_k: None,
            name: "Aluminium".into(),
            young_pa: 70e9,
            poisson: 0.33,
            density_kg_m3: None,
            yield_pa: None,
            conductivity_w_m_k: None,
            thermal_expansion_1_k: None,
            reference_temp_c: None,
        };
        let materials = vec![("Block".to_owned(), st.material.clone(), false), ("Block (Part:2)".to_owned(), aluminium, true)];
        let info = info();
        let html = render_html_report(&HtmlReportInput { body_materials: &materials, ..input(&st, &done, None, &info) });
        for needle in [
            "<h2>Bodies</h2>",
            "id=\"body-table\"",
            "<th>Body</th><th>Material</th><th>Nodes</th><th>Elements</th>",
            "<th>Peak Stress</th><th>Max Disp</th><th>Min SF</th>",
            "<td>Block</td><td>Steel</td><td>600</td><td>300</td><td>120 MPa</td><td>0.002 mm</td><td>WITHHELD — unavailable</td>",
            "<td>Block (Part:2)</td><td>Aluminium (CAD)</td>",
            "<td>80 MPa</td><td>0.002 mm</td><td>WITHHELD — unavailable</td>",
            "<h2>Bonded Ties</h2>",
            "<th>Tie Name</th><th>Main Faces</th><th>Secondary Faces</th><th>Tolerance</th>",
            "<td>Glue &lt;seam&gt;</td><td>Block :: F1:+y</td><td>Block (Part:2) :: F1:-y</td><td>0.1 mm</td>",
        ] {
            assert!(html.contains(needle), "multi-body report lacks `{needle}`");
        }
        assert!(!html.contains("<seam>"));

        // A single-body report has neither table.
        let single = render_html_report(&input(&study(), &completed(), None, &info));
        assert!(!single.contains("id=\"body-table\"") && !single.contains("Bonded Ties"));
    }

    #[test]
    fn report_escapes_every_user_string() {
        let (st, done, info) = (study(), completed(), info());
        let conv = report(ConvergenceVerdict::Refining, true);
        let html = render_html_report(&input(&st, &done, Some(&conv), &info));
        assert!(html.contains("Bracket &lt;load&gt; &amp; &quot;test&quot;"));
        assert!(html.contains("Clamp&lt;script&gt;"));
        assert!(html.contains("Thin wall &lt;2 elements&gt;"));
        assert!(html.contains("face F1:&lt;corner&gt;"));
        assert!(!html.contains("<script>") && !html.contains("<load>") && !html.contains("<corner>"));
        assert_eq!(html_escape("a&<>\"'\u{7}b"), "a&amp;&lt;&gt;&quot;&#39; b");
        assert!(html.contains("Safety status</th><td>Unresolved"));
        assert!(html.contains("Safety factor</th><td>WITHHELD — unresolved"));
        assert!(!html.contains("2.08") && !html.contains("singular"));
    }

    #[test]
    fn report_retains_earlier_mesh_warnings_even_when_the_fine_result_is_clean() {
        let (st, mut done, info) = (study(), completed(), info());
        done.summary.warnings.clear();
        done.inferred_face_warnings.clear();
        let mut conv = report(ConvergenceVerdict::Converged, false);
        conv.levels[0].stress_requires_review = true;
        conv.levels[0].warnings = vec!["Faceted <bore>".into(), "Refine side A & B".into()];
        conv.levels[1].warnings = vec!["Refine side A & B".into()];
        let html = render_html_report(&input(&st, &done, Some(&conv), &info));
        assert!(html.contains("Safety status</th><td>Converged"));
        assert!(html.contains("<h2>Warnings (2)</h2>"));
        assert!(html.contains("<strong>Coarse</strong> · Faceted &lt;bore&gt;"));
        assert!(html.contains("<strong>Coarse, Medium</strong> · Refine side A &amp; B"));
        assert_eq!(html.matches("Refine side A").count(), 1);
        assert!(!html.contains("<bore>"));

        // Even a stale report's stored positive verdict cannot overrule the per-level evidence.
        conv.levels[1].displacement_requires_review = Some(true);
        conv.levels[1].warnings.push("Large bow".into());
        let html = render_html_report(&input(&st, &done, Some(&conv), &info));
        assert!(html.contains("Safety factor</th><td>WITHHELD — unresolved"));
        assert!(html.contains("<strong>Medium</strong> · Large bow"));
        assert!(html.contains("<td>Displacement</td></tr>"));
    }

    #[test]
    fn a_probable_singularity_withholds_the_safety_factor_prominently() {
        let (st, done, info) = (study(), completed(), info());
        let conv = report(ConvergenceVerdict::ProbablySingular, true);
        let inp = input(&st, &done, Some(&conv), &info);
        assert!(safety_factor_withheld(&inp));
        let html = render_html_report(&inp);
        assert!(html.contains("id=\"sf-withheld\""));
        assert!(html.contains("WITHHELD — probable stress singularity"));
        assert!(!html.contains("2.08"), "the single-mesh safety factor must not leak through");
        assert!(html.contains("Mesh convergence study") && html.contains("<polyline"));
        assert_eq!(html.matches("<tr><td>Coarse</td>").count() + html.matches("<tr><td>Medium</td>").count(), 2);
    }

    #[test]
    fn screenshots_embed_only_real_pngs_and_base64_is_standard() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        let (st, done, info) = (study(), completed(), info());
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(b"rest");
        let mut inp = input(&st, &done, None, &info);
        inp.screenshot_png = Some(&png);
        assert!(render_html_report(&inp).contains(&format!("data:image/png;base64,{}", base64_encode(&png))));
        let fake = b"<svg onload=alert(1)>".to_vec();
        inp.screenshot_png = Some(&fake);
        assert!(!render_html_report(&inp).contains("data:image"));

        let dir = std::env::temp_dir().join(format!("fx-fea-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("r.html");
        let n = write_html_report(&inp, &path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn modal_completed() -> CompletedSolve {
        let mode = |n: usize, hz: f64, rigid: bool, ratio: [f64; 3]| fx_fea_types::WireModeInfo {
            mode_number: n,
            frequency_hz: hz,
            eigenvalue: (hz * std::f64::consts::TAU) * (hz * std::f64::consts::TAU),
            is_rigid_body: rigid,
            participation: [0.5, -0.25, 0.0],
            effective_mass_kg: ratio.map(|r| r * 0.785),
            effective_mass_ratio: ratio,
            rotation_participation: [0.0; 3],
            rotation_effective_mass: [0.0; 3],
        };
        let mut done = completed();
        done.summary.stress_jump = None;
        done.summary.modal = Some(fx_fea_types::WireModalSummary {
            total_mass_kg: 0.785,
            total_mass_axis_kg: [0.785; 3],
            center_of_mass_m: [0.05, 0.005, 0.005],
            modes: vec![mode(1, 0.0, true, [1.0, 0.0, 0.0]), mode(2, 812.5, false, [0.0, 0.62, 0.0]), mode(3, 2240.0, false, [0.0, 0.0, 0.7])],
            cumulative_mass_ratio: [1.0, 0.62, 0.7],
            rigid_body_mode_count: 1,
            frequency_requires_review: Some(false),
        });
        done
    }

    #[test]
    fn modal_report_shows_frequencies_mass_and_chart_instead_of_stress() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: Some(5000.0) };
        let (done, info) = (modal_completed(), info());
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Modal (natural frequency) analysis",
            "Modal Analysis Results",
            "Total mass",
            "0.785 kg",
            "(50, 5, 5) mm",
            "1 rigid-body mode",
            "id=\"rigid-body-note\"",
            "100.0% / 62.0% / 70.0%",
            "Natural Frequencies",
            "id=\"mode-table\"",
            "<td>812.5</td>",
            "<td>2240</td>",
            "badge rigid",
            "badge elastic",
            "Eff. Mass X %",
            "Participation Z",
            "id=\"mode-frequency-chart\"",
            "First mode in requested range (≤ 5000 Hz): 812.5 Hz (mode 2).",
            "Modes requested",
            "5000 Hz",
            // Kept from the static report: diagnostics, warnings and reproducibility.
            "Scaled Jacobian (min / mean)",
            "Thin wall &lt;2 elements&gt;",
            "geo-hash-1",
            "mesh-hash-2",
            "stiff-hash-3",
            "solve-hash-4",
            "p2:0.3.0:abc:def",
        ] {
            assert!(html.contains(needle), "modal report lacks `{needle}`");
        }
        for absent in ["Peak von Mises", "Safety factor", "No mesh convergence study was run", "Stress-jump error indicator", "Reaction force"] {
            assert!(!html.contains(absent), "modal report shows static `{absent}`");
        }
        assert_eq!(html.matches("<rect").count(), 5 + 3, "five Jacobian bins and one bar per mode");
        for banned in ["https://", "<script", "<link"] {
            assert!(!html.contains(banned));
        }
    }

    fn buckling_completed(load_factors: &[f64], negative: Vec<f64>) -> CompletedSolve {
        let mut done = completed();
        done.summary.stress_jump = None;
        done.summary.buckling = Some(fx_fea_types::WireBucklingSummary {
            modes: load_factors.iter().enumerate().map(|(i, l)| fx_fea_types::WireBuckleModeInfo { mode_number: i + 1, load_factor: *l }).collect(),
            negative_load_factors: negative,
            shift: None,
            below_shift: None,
            conservative_warning: "Linear buckling over-predicts the collapse load <imperfections>".into(),
            critical_stress_pa: None,
            critical_stress_to_yield: None,
            load_factor_with_yielding: None,
        });
        done
    }

    fn buckle_study() -> FeaStudy {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::Buckle { modes: 3, shift: Some(0.5) };
        st
    }

    #[test]
    fn buckling_report_shows_warning_blf_table_and_chart_instead_of_stress() {
        let st = buckle_study();
        let (done, info) = (buckling_completed(&[3.25, 12.5, 1.5], vec![-4.0]), info());
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Linear buckling analysis",
            "id=\"buckling-conservative-warning\"",
            "Upper bound, not a safe load",
            "Linear buckling over-predicts the collapse load &lt;imperfections&gt;",
            "id=\"blf-headline\"",
            "Critical buckling load factor BLF₁ = 3.25",
            "Linear Buckling Results",
            "Buckling Modes",
            "id=\"buckling-mode-table\"",
            "<th>Mode #</th><th>Load Factor (λ)</th><th>Status</th>",
            "<td>12.5</td>",
            "badge margin",
            "badge caution",
            "id=\"negative-load-factors\"",
            "Negative load factors (-4)",
            "id=\"buckling-load-factor-chart\"",
            "stroke-dasharray",
            "Buckling settings",
            "Load-factor shift",
            "The buckling preload",
            "Pull",
            // Kept: diagnostics, histogram, warnings and reproducibility.
            "Scaled Jacobian (min / mean)",
            "aria-label=\"Scaled Jacobian histogram\"",
            "Thin wall &lt;2 elements&gt;",
            "geo-hash-1",
            "mesh-hash-2",
            "stiff-hash-3",
            "solve-hash-4",
            "p2:0.3.0:abc:def",
            "fea-worker version",
        ] {
            assert!(html.contains(needle), "buckling report lacks `{needle}`");
        }
        for absent in ["Peak von Mises", "Safety factor", "No mesh convergence study was run", "Stress-jump error indicator", "Modal Analysis"] {
            assert!(!html.contains(absent), "buckling report shows `{absent}`");
        }
        assert_eq!(html.matches("<rect").count(), 5 + 3, "five Jacobian bins and one bar per buckling mode");
        for banned in ["https://", "<script", "<link"] {
            assert!(!html.contains(banned));
        }
    }

    #[test]
    fn buckling_report_judges_the_margin_with_yielding_allowed_for() {
        let (st, info) = (buckle_study(), info());
        let render = |limited: Option<f64>| {
            let mut done = buckling_completed(&[14.0, 30.0], Vec::new());
            if let Some(b) = done.summary.buckling.as_mut() {
                b.critical_stress_pa = Some(1.61e9);
                b.critical_stress_to_yield = Some(6.44);
                b.load_factor_with_yielding = limited;
            }
            render_html_report(&input(&st, &done, None, &info))
        };
        let elastic = render(None);
        assert!(elastic.contains("banner ok\" id=\"blf-headline\"") && elastic.contains("1610 MPa (644% of the yield strength)"));
        assert!(!elastic.contains("With yielding allowed for") && !elastic.contains("with yielding allowed for"));
        let yields = render(Some(2.4));
        assert!(yields.contains("banner ok\" id=\"blf-headline\"") && yields.contains("expect about 2.4 instead"));
        let low = render(Some(1.5));
        assert!(low.contains("banner warn\" id=\"blf-headline\"") && low.contains("badge caution") && !low.contains("badge margin\""));
        assert!(low.contains("fill=\"#c77700\"") && !low.contains("fill=\"#1565c0\""), "the chart is coloured like the table");
        let fails = render(Some(0.9));
        assert!(fails.contains("banner withheld\" id=\"blf-headline\"") && fails.contains("Yields at or below load"));
        for html in [&elastic, &yields, &low, &fails] {
            assert!(!html.to_ascii_lowercase().contains("conservative upper"), "an upper bound is not conservative");
        }
    }

    #[test]
    fn buckling_report_flags_blf_at_or_below_one_and_handles_no_positive_modes() {
        let st = buckle_study();
        let info = info();
        let critical = render_html_report(&input(&st, &buckling_completed(&[0.8, 2.4], Vec::new()), None, &info));
        assert!(critical.contains("banner withheld\" id=\"blf-headline\""), "BLF₁ <= 1 is the critical banner");
        assert!(critical.contains("buckles at or below the applied preload"));
        assert!(critical.contains("badge critical"));
        assert!(!critical.contains("id=\"negative-load-factors\""));
        let exactly_one = render_html_report(&input(&st, &buckling_completed(&[1.0], Vec::new()), None, &info));
        assert!(exactly_one.contains("buckles at or below the applied preload"));

        // Pure tension: no positive mode, reversed-load factors noted, warning still shown.
        let tension = render_html_report(&input(&st, &buckling_completed(&[], vec![-7.5, -20.0]), None, &info));
        assert!(tension.contains("No positive buckling load factor was found") && tension.contains("one with pressure inside"));
        assert!(tension.contains("Negative load factors (-7.5, -20)"));
        assert!(tension.contains("id=\"buckling-conservative-warning\""));
        assert!(!tension.contains("id=\"buckling-mode-table\""));
        assert!(!tension.contains("id=\"buckling-load-factor-chart\""));

        // An empty worker warning still shows a caution; the chart survives hostile values.
        let mut blank = buckling_completed(&[f64::NAN, f64::INFINITY, -1.0], Vec::new());
        if let Some(b) = blank.summary.buckling.as_mut() {
            b.conservative_warning = "  ".into();
        }
        let html = render_html_report(&input(&st, &blank, None, &info));
        assert!(html.contains("real structures with imperfections usually buckle at a lower load"));
        assert!(!html.contains("NaN\"") && !html.contains("inf\""));
        let empty = buckling_completed(&[], Vec::new()).summary.buckling.unwrap();
        let svg = buckling_load_factor_svg(&empty);
        assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
    }

    fn thermal_summary(reference: Option<f64>) -> fx_fea_types::WireThermalSummary {
        fx_fea_types::WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 100.0,
            max_heat_flux_w_m2: 4e4,
            total_heat_in_w: 12.5,
            total_heat_out_w: 12.25,
            heat_balance_error_rel: 0.02,
            reference_temp_c: reference,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: None,
            heat_flow_negligible: false,
            boundary_heat_flows: Vec::new(),
        }
    }

    fn thermal_items(st: &mut FeaStudy) {
        st.material.conductivity_w_m_k = Some(50.0);
        st.material.thermal_expansion_1_k = Some(12e-6);
        st.constraints.push(WireConstraint::Temperature {
            name: "Hot<face>".into(),
            face_names: vec!["F1:-x".into()],
            face_refs: Vec::new(),
            temperature_c: 100.0,
        });
        st.loads.push(WireLoad::Convection {
            name: "Air".into(),
            face_names: vec!["F1:+y".into()],
            face_refs: Vec::new(),
            film_w_m2_k: 25.0,
            ambient_temp_c: 20.0,
        });
        st.loads.push(WireLoad::HeatGeneration { name: "Coil".into(), body: None, power_w_m3: 5e5 });
    }

    #[test]
    fn thermal_report_shows_thermal_results_without_stress_or_safety_factor() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::Thermal;
        st.loads.clear();
        st.constraints.clear();
        thermal_items(&mut st);
        let mut done = completed();
        done.summary.thermal = Some(thermal_summary(None));
        done.summary.stress_jump = None;
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Steady thermal analysis",
            "<h2>Thermal Results</h2>",
            "id=\"thermal-results\"",
            "id=\"thermal-summary\"",
            "Temperature 20 °C to 100 °C",
            "Minimum temperature",
            "100 °C",
            "Maximum heat flux",
            "40 kW/m²",
            "Total heat in",
            "12.5 W",
            "12.25 W",
            "Heat balance error",
            "2.0%",
            "<h2>Thermal Boundary Conditions</h2>",
            "Hot&lt;face&gt;",
            "temperature_c = 100.0",
            "<h2>Thermal Loads</h2>",
            "convection",
            "heat generation",
            "(whole body)",
            "Thermal conductivity",
            "50 W/(m·K)",
            "Thermal expansion",
            "12 µm/(m·K)",
            "Steady-state conduction",
            "solve-hash-4",
        ] {
            assert!(html.contains(needle), "thermal report lacks `{needle}`");
        }
        for absent in [
            "Peak von Mises",
            "Safety factor",
            "No mesh convergence study was run",
            "Stress-jump error indicator",
            "Reaction force",
            "<h2>Supports</h2>",
            "<h2>Loads</h2>",
            "Reference temperature",
        ] {
            assert!(!html.contains(absent), "thermal report shows static `{absent}`");
        }
        // A result without its thermal block still says so, without inventing stress.
        let mut bare = completed();
        bare.summary.thermal = None;
        let html = render_html_report(&input(&st, &bare, None, &info));
        assert!(html.contains("The worker reported no thermal results") && !html.contains("Peak von Mises"));
        // An unbalanced result is flagged.
        let mut off = done.clone();
        off.summary.thermal = Some(fx_fea_types::WireThermalSummary { heat_balance_error_rel: 0.2, ..thermal_summary(None) });
        assert!(render_html_report(&input(&st, &off, None, &info)).contains("Heat balance error is above 5%"));
    }

    #[test]
    fn thermal_stress_report_shows_thermal_and_static_results() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::ThermalStress { reference_temp_c: 22.5 };
        thermal_items(&mut st);
        let mut done = completed();
        done.summary.thermal = Some(thermal_summary(Some(22.5)));
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Thermal stress analysis",
            "<h2>Thermal Results</h2>",
            "<th>Study reference temperature (fallback)</th><td>22.5 °C</td>",
            "<th>Stress-free temperature</th><td>not reported per body by this worker</td>",
            "<th>Stress-free temperature</th><td>22.5 °C (study fallback)</td>",
            "<h2>Results</h2>",
            "Peak von Mises (nodal averaged)",
            "Safety factor",
            "2.08",
            "<h2>Supports</h2>",
            "Clamp&lt;script&gt;",
            "<h2>Loads</h2>",
            "Pull",
            "<h2>Thermal Boundary Conditions</h2>",
            "<h2>Thermal Loads</h2>",
            "Stress-jump error indicator",
        ] {
            assert!(html.contains(needle), "thermal stress report lacks `{needle}`");
        }
        // Mechanical and thermal items each appear once, in their own table.
        assert_eq!(html.matches("Hot&lt;face&gt;").count(), 1);
        assert_eq!(html.matches("<td>Pull</td>").count(), 1);
    }

    #[test]
    fn thermal_stress_report_shows_each_bodys_own_stress_free_temperature() {
        // Two bodies disagree: one material sets 25 °C of its own, the other follows the
        // study's 20 °C. The report shows each body's effective value, the study's as fallback.
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        thermal_items(&mut st);
        let warm = WireMaterial { name: "Warm-set".into(), reference_temp_c: Some(25.0), ..st.material.clone() };
        let plain = WireMaterial { reference_temp_c: None, ..st.material.clone() };
        let materials = vec![("Block".to_owned(), warm, false), ("Block (Part:2)".to_owned(), plain, false)];
        let mut done = completed();
        done.summary.thermal = Some(fx_fea_types::WireThermalSummary { body_reference_temps_c: vec![25.0, 20.0], ..thermal_summary(Some(20.0)) });
        let info = info();
        let html = render_html_report(&HtmlReportInput { body_materials: &materials, ..input(&st, &done, None, &info) });
        for needle in [
            "<th>Study reference temperature (fallback)</th><td>20 °C</td>",
            "<th>Stress-free temperature: Block</th><td>25 °C (body material)</td>",
            "<th>Stress-free temperature: Block (Part:2)</th><td>20 °C (study fallback)</td>",
        ] {
            // Once in the settings, once in the results.
            assert_eq!(html.matches(needle).count(), 2, "report shows `{needle}` twice: settings and results");
        }
        // Before a solve reports them, the settings predict the same from the materials.
        let refs = effective_reference_temps(20.0, &[], &[("Block".to_owned(), &materials[0].1), ("Block (Part:2)".to_owned(), &materials[1].1)]);
        assert_eq!(refs, [("Block".to_owned(), 25.0, ReferenceSource::Material), ("Block (Part:2)".to_owned(), 20.0, ReferenceSource::Study)]);
        // The worker's value wins over the prediction.
        assert_eq!(effective_reference_temps(20.0, &[30.0], &[("Block".to_owned(), &materials[0].1)])[0].1, 30.0);
    }

    #[test]
    fn multibody_thermal_report_lists_per_body_temperatures() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::Thermal;
        let mut done = completed();
        done.summary.thermal = Some(thermal_summary(None));
        let body = |id: &str, lo: f64, hi: f64| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 10,
            element_count: 5,
            max_displacement_m: 0.0,
            max_von_mises_pa: 0.0,
            min_safety_factor: None,
            min_temperature_c: Some(lo),
            max_temperature_c: Some(hi),
        };
        done.summary.body_summaries = vec![body("Fin", 20.0, 55.5), body("Base", 55.0, 100.0)];
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("<th>Min T</th><th>Max T</th>"), "{html}");
        assert!(html.contains("<td>20 °C</td><td>55.5 °C</td>") && html.contains("<td>55 °C</td><td>100 °C</td>"));
        assert!(!html.contains("<th>Peak Stress</th>"), "a pure thermal body table shows no stress");
        st.analysis = fx_fea_types::WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("<th>Min T</th><th>Max T</th><th>Peak Stress</th><th>Max Disp</th><th>Min SF</th>"));
        assert_eq!(heat_flux(250.0), "250 W/m²");
        assert_eq!(heat_flux(2.5e6), "2.5 MW/m²");
    }

    fn nonlinear_summary(final_load_factor: f64, contacts: bool) -> WireNonlinearSummary {
        let point = |lf: f64, d: f64| WireIncrementPoint {
            load_factor: lf,
            max_displacement_m: d,
            max_von_mises_pa: lf * 260e6,
            reaction_force_mag_n: lf * 1000.0,
            iterations: 4,
        };
        WireNonlinearSummary {
            nonlinear_geometry: true,
            converged_increments: 4,
            total_iterations: 17,
            cutbacks: 1,
            final_load_factor,
            max_plastic_strain: 0.0123,
            history: vec![point(0.25, 1e-4), point(0.5, 2.2e-4), point(0.75, 4e-4), point(final_load_factor, 9e-4)],
            contacts: if contacts {
                vec![fx_fea_types::WireContactSummary {
                    name: "Jaw <A>".into(),
                    closed_nodes: 42,
                    open_nodes: 6,
                    max_pressure_pa: 85e6,
                    normal_force_n: 998.0,
                    max_penetration_m: 2e-7,
                }]
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn nonlinear_report_shows_history_chart_contacts_and_plasticity() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.25,
            max_increments: 40,
            line_search: true,
            arc_length: None,
            preload_loads: Vec::new(),
        };
        st.material.hardening_modulus_pa = Some(2e9);
        st.contacts = vec![fx_fea_types::WireContact {
            name: "Jaw <A>".into(),
            main: vec![fx_fea_types::WireFaceRef { body: 0, face: "F1:+y".into() }],
            secondary: vec![fx_fea_types::WireFaceRef { body: 1, face: "F1:-y".into() }],
            friction: 0.15,
            penalty_scale: None,
        }];
        let mut done = completed();
        done.summary.nonlinear = Some(nonlinear_summary(1.0, true));
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Nonlinear static analysis",
            "<h2>Nonlinear Static Results</h2>",
            "Full load reached",
            "Converged increments",
            "Newton iterations (total)",
            "<td>17</td>",
            "Cut-backs",
            "Max equivalent plastic strain (PEEQ)",
            "1.23%",
            "id=\"load-displacement\"",
            "<polyline",
            "0.9 mm (max displacement)",
            "id=\"contact-results\"",
            "Jaw &lt;A&gt;",
            "<td>42</td>",
            "85 MPa",
            "998 N",
            "<h2>Nonlinear settings</h2>",
            "On (total Lagrangian)",
            "First load increment",
            "25% of the load",
            "Line search",
            "<h2>Contact pairs</h2>",
            "body 2 F1:-y",
            "1 (automatic)",
            "Hardening modulus",
            "2 GPa (bilinear isotropic)",
            "the mesh study does not run nonlinear studies",
            "Incremental nonlinear static analysis",
            "Peak von Mises (nodal averaged)",
        ] {
            assert!(html.contains(needle), "nonlinear report lacks `{needle}`");
        }
        assert!(!html.contains("Jaw <A>"), "contact names are escaped");
        assert!(!html.contains("Linear elastic, small-displacement"));
        assert!(!html.contains("No mesh convergence study was run"));
        // Five points on the curve: the unloaded origin, then the four increments.
        let svg = load_displacement_svg(&nonlinear_summary(1.0, false).history);
        let polyline = svg.lines().find(|l| l.starts_with("<polyline")).unwrap();
        assert_eq!(polyline.matches(',').count(), 5, "{polyline}");
        assert_eq!(svg.matches("<circle").count(), 4);
    }

    #[test]
    fn nonlinear_report_flags_a_partial_load_and_survives_hostile_history() {
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::nonlinear_default();
        st.material.hardening_modulus_pa = Some(0.0);
        let mut done = completed();
        let mut nl = nonlinear_summary(0.62, false);
        nl.max_plastic_strain = 0.0;
        done.summary.nonlinear = Some(nl);
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in ["Stopped at 62% of the load", "λ = 0.62", "0 (perfectly plastic)", "0%"] {
            assert!(html.contains(needle), "partial nonlinear report lacks `{needle}`");
        }
        assert!(!html.contains("id=\"contact-results\"") && !html.contains("<h2>Contact pairs</h2>"));
        // Non-finite and empty histories still draw a well-formed chart.
        let hostile = [f64::NAN, f64::INFINITY, -1.0, 0.0]
            .iter()
            .map(|v| WireIncrementPoint { load_factor: *v, max_displacement_m: *v, max_von_mises_pa: *v, reaction_force_mag_n: *v, iterations: 0 })
            .collect::<Vec<_>>();
        for history in [hostile, Vec::new()] {
            let svg = load_displacement_svg(&history);
            assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
            assert!(!svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    fn transient_summary() -> fx_fea_types::WireTransientThermalSummary {
        let point = |t: f64, lo: f64, hi: f64| fx_fea_types::WireTimeTempPoint { time_s: t, min_temperature_c: lo, max_temperature_c: hi };
        fx_fea_types::WireTransientThermalSummary {
            end_time_s: 120.0,
            dt_s: 2.0,
            initial_temp_c: 20.0,
            step_count: 60,
            min_temperature_c: 20.0,
            max_temperature_c: 95.5,
            history: vec![point(0.0, 20.0, 20.0), point(60.0, 21.0, 70.0), point(120.0, 24.0, 95.5)],
            actual_dt_s: None,
            overall_min_temperature_c: None,
            overall_max_temperature_c: None,
        }
    }

    #[test]
    fn transient_thermal_report_shows_time_history_chart_without_stress() {
        let mut st = study();
        st.analysis = WireAnalysisType::TransientThermal { end_time_s: 120.0, dt_s: 2.0, initial_temp_c: 20.0, theta: 0.5 };
        st.loads.clear();
        st.constraints.clear();
        thermal_items(&mut st);
        st.material.specific_heat_j_kg_k = Some(490.0);
        let mut done = completed();
        done.summary.transient_thermal = Some(transient_summary());
        done.summary.stress_jump = None;
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Transient thermal analysis",
            "<h2>Transient Thermal Results</h2>",
            "id=\"transient-results\"",
            "id=\"transient-summary\"",
            "Temperature 20 °C to 95.5 °C at the end time",
            "(120 s, 60 time steps)",
            "Time step (requested)",
            "Time step (solved, equal steps)",
            "Temperature range at the start",
            "20 °C to 20 °C",
            "Temperature range at the end",
            "24 °C to 95.5 °C",
            "id=\"temperature-time\"",
            "class=\"t-max\"",
            "class=\"t-min\"",
            "120 s (time)",
            "<h2>Transient settings</h2>",
            "0.5 (Crank–Nicolson)",
            "Specific heat",
            "490 J/(kg·K)",
            "<h2>Thermal Boundary Conditions</h2>",
            "Transient conduction",
        ] {
            assert!(html.contains(needle), "transient report lacks `{needle}`");
        }
        for absent in ["Peak von Mises", "Safety factor", "No mesh convergence study was run", "Stress-jump error indicator", "<h2>Supports</h2>"] {
            assert!(!html.contains(absent), "transient report shows static `{absent}`");
        }
        assert!(!html.contains("all saved times"), "an older worker's result never claims the range over all times");
        let mut bare = completed();
        bare.summary.transient_thermal = None;
        let html = render_html_report(&input(&st, &bare, None, &info));
        assert!(html.contains("The worker reported no transient thermal results") && !html.contains("Peak von Mises"));
    }

    #[test]
    fn cooling_transient_report_tells_the_all_time_peak_from_the_end_time_one() {
        // A part starting at 100 °C cools to about 46 °C: the hottest it ever was is the start.
        let mut st = study();
        st.analysis = WireAnalysisType::TransientThermal { end_time_s: 120.0, dt_s: 35.0, initial_temp_c: 100.0, theta: 1.0 };
        st.loads.clear();
        st.constraints.clear();
        thermal_items(&mut st);
        st.material.specific_heat_j_kg_k = Some(490.0);
        let point = |t: f64, lo: f64, hi: f64| fx_fea_types::WireTimeTempPoint { time_s: t, min_temperature_c: lo, max_temperature_c: hi };
        let cooling = fx_fea_types::WireTransientThermalSummary {
            end_time_s: 120.0,
            dt_s: 35.0,
            initial_temp_c: 100.0,
            step_count: 4,
            min_temperature_c: 41.0,
            max_temperature_c: 46.0,
            history: vec![
                point(0.0, 100.0, 100.0),
                point(30.0, 70.0, 80.0),
                point(60.0, 55.0, 62.0),
                point(90.0, 46.0, 52.0),
                point(120.0, 41.0, 46.0),
            ],
            actual_dt_s: Some(30.0),
            overall_min_temperature_c: Some(41.0),
            overall_max_temperature_c: Some(100.0),
        };
        let mut done = completed();
        done.summary.transient_thermal = Some(cooling);
        done.summary.stress_jump = None;
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Temperature 41 °C to 100 °C</strong> over all saved times up to 120 s (41 °C to 46 °C at the end time)",
            "<th>Highest temperature (all saved times)</th><td>100 °C</td>",
            "<th>Highest temperature at the end time</th><td>46 °C</td>",
            "<th>Time step (requested)</th><td>35 s</td>",
            "<th>Time step (solved, equal steps)</th><td>30 s</td>",
        ] {
            assert!(html.contains(needle), "cooling report lacks `{needle}`");
        }
    }

    #[test]
    fn temperature_time_chart_survives_hostile_and_flat_histories() {
        let p = |t: f64, lo: f64, hi: f64| fx_fea_types::WireTimeTempPoint { time_s: t, min_temperature_c: lo, max_temperature_c: hi };
        for history in [
            Vec::new(),
            vec![p(0.0, 20.0, 20.0)],
            vec![p(f64::NAN, f64::INFINITY, f64::NEG_INFINITY), p(-5.0, 1e300, -1e300)],
            vec![p(0.0, 20.0, 20.0), p(10.0, 20.0, 20.0)],
        ] {
            let svg = temperature_time_svg(&history);
            assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
            assert!(!svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    fn harmonic_summary() -> fx_fea_types::WireHarmonicSummary {
        let point = |f: f64, a: f64, ph: f64| fx_fea_types::WireHarmonicPoint { frequency_hz: f, max_amplitude_m: a, phase_deg: ph };
        fx_fea_types::WireHarmonicSummary {
            start_hz: 10.0,
            stop_hz: 500.0,
            damping_ratio: 0.02,
            peak_frequency_hz: 250.0,
            peak_amplitude_m: 4e-4,
            sweep: vec![point(10.0, 1e-5, -1.0), point(250.0, 4e-4, -90.0), point(500.0, 2e-6, -178.0)],
        }
    }

    #[test]
    fn harmonic_report_shows_frf_chart_and_resonance_peak_instead_of_static_stress() {
        let mut st = study();
        st.analysis = WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 500.0, points: 3, damping_ratio: 0.02, log_spacing: true };
        let mut done = completed();
        done.summary.harmonic = Some(harmonic_summary());
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Harmonic frequency response analysis",
            "<h2>Harmonic Frequency Response Results</h2>",
            "id=\"harmonic-summary\"",
            "Resonance peak at 250 Hz",
            "0.4 mm",
            "Peak resonance frequency",
            "Phase at the peak",
            "-90°",
            "Damping ratio ζ",
            "2.0%",
            "id=\"frf-amplitude\"",
            "<polyline",
            "class=\"peak\"",
            "500 Hz (frequency)",
            "<h2>Harmonic settings</h2>",
            "Logarithmic",
            "<h2>Supports</h2>",
            "<h2>Loads</h2>",
            "Linear steady-state harmonic response",
        ] {
            assert!(html.contains(needle), "harmonic report lacks `{needle}`");
        }
        for absent in ["No mesh convergence study was run", "Stress-jump error indicator", "loads do not affect natural frequencies"] {
            assert!(!html.contains(absent), "harmonic report shows `{absent}`");
        }
        // A worker that also sends its modal basis still reports as harmonic, with its loads.
        done.summary.modal = Some(fx_fea_types::WireModalSummary {
            total_mass_kg: 1.0,
            total_mass_axis_kg: [1.0; 3],
            center_of_mass_m: [0.0; 3],
            modes: Vec::new(),
            cumulative_mass_ratio: [0.0; 3],
            rigid_body_mode_count: 0,
            frequency_requires_review: Some(false),
        });
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("Resonance peak at 250 Hz") && !html.contains("loads do not affect natural frequencies"));
        let mut bare = completed();
        bare.summary.harmonic = None;
        assert!(render_html_report(&input(&st, &bare, None, &info)).contains("The worker reported no frequency response results"));
    }

    #[test]
    fn frf_chart_marks_the_peak_and_survives_hostile_sweeps() {
        let svg = frf_amplitude_svg(&harmonic_summary().sweep, 250.0);
        assert_eq!(svg.matches("class=\"peak\"").count(), 1);
        assert!(svg.contains(">250 Hz<"), "{svg}");
        let p = |f: f64, a: f64| fx_fea_types::WireHarmonicPoint { frequency_hz: f, max_amplitude_m: a, phase_deg: f64::NAN };
        for (sweep, peak) in
            [(Vec::new(), 0.0), (vec![p(100.0, 1e-3)], 100.0), (vec![p(f64::NAN, f64::INFINITY), p(-5.0, -1.0), p(1e300, f64::NAN)], f64::NAN)]
        {
            let svg = frf_amplitude_svg(&sweep, peak);
            assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
            assert!(!svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    #[test]
    fn fatigue_and_shell_are_reported() {
        use fx_fea_types::{WireFatigueSummary, WireMeanStressCorrection, WireShellSection};
        let info = info();
        let mut st = study();
        st.shell = Some(WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let mut done = completed();
        done.summary.fatigue = Some(WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: WireMeanStressCorrection::Gerber,
            min_life_cycles: 2.5e5,
            max_damage: 4.0,
            min_fatigue_sf: 0.8,
            design_cycles: 1e6,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.8),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        });
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Fatigue (S–N) Life Results",
            "Load ratio R",
            "<td>-1</td>",
            "Gerber",
            "Min Life Cycles",
            "250000 cycles",
            "Max Damage D",
            "<td>4</td>",
            "Safety factor (at 1.0000e6 cycles)",
            "Infinite-life endurance SF",
            "<td>0.8</td>",
            "banner warn\" id=\"fatigue-summary",
            "Shell t = 2 mm",
        ] {
            assert!(html.contains(needle), "report lacks `{needle}`");
        }

        // A design curve names both lives, and the allowance for small notches says what it is.
        let mut designed = done.clone();
        if let Some(f) = designed.summary.fatigue.as_mut() {
            f.median_life_cycles = Some(7.5e5);
            f.notch_estimate = Some(WireFatigueNotchEstimate {
                life_cycles: INFINITE_LIFE_CYCLES,
                safety_factor: 0.9,
                position_m: [0.0; 3],
                stress_factor: 0.93,
                notch_radius_m: Some(1e-3),
            });
        }
        let mut with_scatter = st.clone();
        with_scatter.fatigue = serde_json::from_value(serde_json::json!({
            "ultimate_pa": 400e6, "endurance_pa": 100e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 97.7, "tests": 12},
            "sn_curve": [{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 120e6}]
        }))
        .unwrap();
        let html = render_html_report(&input(&with_scatter, &designed, None, &info));
        for needle in [
            "97.7% of parts survive, for a standard deviation of 0.2 in log10(life), with 95% confidence from 12 tests spread evenly over the tested stresses, and inside those only",
            "Min Life Cycles (design curve)</th><td>250000 cycles",
            "Min Life Cycles (median curve)</th><td>750000 cycles",
            "Infinite (≥10⁹), with 0.93 of the stress at the most damaged point, notch radius 1 mm. Not a safe life",
            "The design curve allows for the scatter between specimens only",
            "its confidence does not hold outside the tested stresses",
        ] {
            assert!(html.contains(needle), "design-curve report lacks `{needle}`");
        }
        assert!(!html.contains("about half of all parts fail"));
        // Without a number of tests there is no confidence, and on an assumed curve no share of parts either.
        if let Some(scatter) = with_scatter.fatigue.as_mut().and_then(|f| f.scatter.as_mut()) {
            scatter.tests = None;
        }
        let html = render_html_report(&input(&with_scatter, &designed, None, &info));
        assert!(html.contains("only if the curve were exactly known. No number of tests was given, which is the least safe setting"));
        assert!(!html.contains("confidence"), "no tests, no confidence");
        for tests in [None, Some(12)] {
            if let Some(f) = with_scatter.fatigue.as_mut() {
                f.sn_curve.clear();
                f.scatter = Some(WireFatigueScatter { log_life_sd: 0.2, survival_percent: 97.7, tests });
            }
            let html = render_html_report(&input(&with_scatter, &designed, None, &info));
            assert!(html.contains("The curve is assumed, so no share of surviving parts holds"), "{tests:?}");
            assert!(!html.contains("of parts survive") && !html.contains("confidence"), "{tests:?}");
        }

        // The strength used, why, and what stays constant.
        let mut cycled = st.clone();
        cycled.loads = serde_json::from_value(serde_json::json!([
            {"kind": "force_on_faces", "name": "Pull", "face_names": ["F"], "force_n": [1.0, 0.0, 0.0]},
            {"kind": "force_on_faces", "name": "Dead <load>", "face_names": ["F"], "force_n": [1.0, 0.0, 0.0]}
        ]))
        .unwrap();
        let mut rows = |more: serde_json::Value| {
            let mut fatigue = serde_json::json!({"ultimate_pa": 400e6, "endurance_pa": 170e6});
            for (key, value) in more.as_object().unwrap() {
                fatigue[key] = value.clone();
            }
            cycled.fatigue = serde_json::from_value(fatigue).unwrap();
            render_html_report(&input(&cycled, &done, None, &info))
        };
        let curve = serde_json::json!([{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 170e6}]);
        for (more, needles) in [
            (serde_json::json!({}), ["S_e = 170 MPa at 1.0000e6 cycles", "<th>Surface</th><td>Not said: S_e is used as entered</td>"]),
            (
                serde_json::json!({"surface": "hot_rolled", "constant": {"loads": ["Dead <load>"]}}),
                ["Hot-rolled: S_e = 132.8", "<th>Loads that stay constant</th><td>Dead &lt;load&gt;</td>"],
            ),
            // The point that the solver's curve ends at is the one reported.
            (
                serde_json::json!({"surface": "hot_rolled"}),
                ["0.78 of the 170 MPa entered. The curve falls on to 113.", " MPa at 3.0000e6 cycles</td>"],
            ),
            (serde_json::json!({"surface": "forged", "constant": {}}), ["Forged: S_e = 119", "None: all rise and fall together"]),
            (
                serde_json::json!({"surface": "machined", "sn_curve": curve}),
                ["S_e = 170 MPa at 1.0000e6 cycles", "Machined or cold-drawn: the measured curve and S_e are used as entered"],
            ),
        ] {
            let html = rows(more);
            for needle in needles {
                assert!(html.contains(needle), "report lacks `{needle}`");
            }
        }

        // Infinite life, and no fatigue or shell at all.
        if let Some(f) = done.summary.fatigue.as_mut() {
            f.min_life_cycles = 1e12;
            f.infinite_life = true;
            f.max_damage = 0.0;
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("Infinite (≥10⁹)") && html.contains("Diagnostic fatigue estimate"));
        assert!(!html.contains("banner ok\" id=\"fatigue-summary") && !html.contains("The part reaches the design life"));
        // A finite life at the 10⁹ display cap is not infinite: only the worker's flag says so.
        if let Some(f) = done.summary.fatigue.as_mut() {
            f.min_life_cycles = 1e9;
            f.infinite_life = false;
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(!html.contains("Infinite (≥10⁹)") && html.contains("≥1.0000e9 cycles"), "a capped life is at least 10⁹ cycles");
        done.summary.fatigue = None;
        st.shell = None;
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(!html.contains("Fatigue (S–N)") && !html.contains("Shell t ="));
    }

    #[test]
    fn topology_report_shows_volume_compliance_and_chart_instead_of_static_stress() {
        let mut st = study();
        st.analysis = WireAnalysisType::TopologyOpt {
            volume_fraction: 0.4,
            penalty: 3.0,
            filter_radius_m: 0.0,
            max_iterations: 30,
            preserve_bc_regions: true,
            symmetry_plane: None,
            crisp_edges: true,
            min_member_thickness_m: 0.0,
        };
        let mut done = completed();
        done.summary.topology = Some(fx_fea_types::WireTopologySummary {
            volume_fraction_target: 0.4,
            volume_fraction_achieved: 0.402,
            penalty: 3.0,
            filter_radius_m: 0.0018,
            compliance_initial_j: 2.0,
            compliance_final_j: 0.8,
            iterations: 4,
            converged: true,
            compliance_history_j: vec![2.0, 1.4, 1.0, 0.8],
            grey_measure: Some(0.035),
            projection_beta: Some(64.0),
            compliance_solid_j: Some(0.4),
            final_shape: Some(fx_fea_types::WireTopologyShape { compliance_j: 0.8, max_displacement_m: 1.25e-3, volume_fraction: 0.401 }),
        });
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Topology optimization (SIMP)",
            "<h2>Topology Optimization</h2>",
            "id=\"topology-summary\"",
            "Converged after 4 iterations",
            "40.2% of the material kept",
            "target 40.0%",
            "stiffness gain 150%",
            "Compliance (initial / final)",
            "2 J / 0.8 J",
            "id=\"topology-compliance\"",
            "<polyline",
            "class=\"final\"",
            "4 (iteration)",
            "<h2>Topology settings</h2>",
            "Automatic (1.8 × mean edge length)",
            "<tr><th>Crisp edges</th><td>On (solid/void edges sharpened by projection)</td></tr>",
            "<tr><th>Member thickness to aim for</th><td>None</td></tr>",
            "<tr><th>Grey measure (0 = all solid or void)</th><td>3.5%</td></tr>",
            "<tr><th>Edge sharpness β</th><td>64</td></tr>",
            "<tr><th>Final shape solved as a plain part: compliance</th><td>0.8 J</td></tr>",
            "<tr><th>Final shape: volume kept</th><td>40.1%</td></tr>",
            "<tr><th>Final shape: stiffness against the whole part</th><td>50.0%</td></tr>",
            "<h2>Supports</h2>",
            "<h2>Loads</h2>",
            "not a checked design",
        ] {
            assert!(html.contains(needle), "topology report lacks `{needle}`");
        }
        for absent in ["Stress-jump error indicator", "id=\"sf-withheld\"", "Linear elastic, small-displacement analysis"] {
            assert!(!html.contains(absent), "topology report shows `{absent}`");
        }
        // Not converged reads as a warning; an empty history draws no chart.
        if let Some(t) = done.summary.topology.as_mut() {
            t.converged = false;
            t.compliance_history_j.clear();
            t.final_shape = None;
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("<tr><th>Final shape solved as a plain part</th><td>Not possible: see the warnings</td></tr>"));
        assert!(html.contains("banner warn\" id=\"topology-summary\"") && html.contains("Stopped at the iteration limit"));
        assert!(!html.contains("id=\"topology-compliance\""));
        assert!(html.contains("Kept solid (elements on support and load faces are never removed)") && html.contains("<td>None</td>"));
        st.analysis = WireAnalysisType::TopologyOpt {
            volume_fraction: 0.4,
            penalty: 3.0,
            filter_radius_m: 0.0,
            max_iterations: 30,
            preserve_bc_regions: false,
            symmetry_plane: Some(WireSymmetryAxis::Y),
            crisp_edges: false,
            min_member_thickness_m: 0.008,
        };
        if let Some(t) = done.summary.topology.as_mut() {
            (t.grey_measure, t.projection_beta) = (Some(0.4), None);
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(
            html.contains("Free to optimize") && html.contains("About the XZ plane (normal to Y)") && html.contains("id=\"topology-settings-note\"")
        );
        assert!(html.contains("<td>Off (grey-edged result)</td>") && html.contains("<tr><th>Member thickness to aim for</th><td>8 mm</td></tr>"));
        assert!(html.contains("<tr><th>Grey measure (0 = all solid or void)</th><td>40.0%</td></tr>") && !html.contains("Edge sharpness β"));
        done.summary.topology = None;
        assert!(render_html_report(&input(&st, &done, None, &info)).contains("The worker reported no topology optimization results"));
        // A hostile history never panics and stays inside the chart.
        let svg = compliance_history_svg(&[f64::NAN, f64::INFINITY, -1.0, 0.0]);
        assert!(svg.contains("<polyline") && !svg.contains("NaN") && !svg.contains("inf"));
        assert!(compliance_history_svg(&[]).contains("</svg>"));
    }

    fn drop_history() -> Vec<WireDropHistoryPoint> {
        let p = |t: f64, s: f64, ke: f64, ie: f64, f: f64| WireDropHistoryPoint {
            time_s: t,
            max_displacement_m: 1e-5,
            max_von_mises_pa: s,
            kinetic_energy_j: ke,
            internal_energy_j: ie,
            contact_force_n: f,
        };
        vec![p(0.0, 0.0, 1.0, 0.0, 0.0), p(0.001, 180e6, 0.2, 0.75, 3200.0), p(0.002, 40e6, 0.6, 0.35, 0.0)]
    }

    fn contact_drop() -> (FeaStudy, CompletedSolve) {
        let mut st = study();
        st.analysis = WireAnalysisType::drop_test_default();
        let mut done = completed();
        done.summary.drop_test = Some(WireDropSummary {
            impact_velocity_m_s: 4.43,
            duration_s: 0.002,
            increments: 1200,
            min_dt_s: 1.6e-6,
            peak_von_mises_pa: 180e6,
            peak_displacement_m: 4e-5,
            peak_contact_force_n: 3200.0,
            peak_deceleration_g: 410.0,
            energy_balance_rel: 0.012,
            history: drop_history(),
            launch_speed_m_s: Some(4.429),
            observed_impact_speed_m_s: Some(4.43),
            floor_contact_detected: true,
        });
        done.summary.notes = vec!["Leaves the floor at <2 m/s".into()];
        (st, done)
    }

    #[test]
    fn drop_report_shows_peaks_energy_balance_and_time_charts_instead_of_static_stress() {
        let (st, mut done) = contact_drop();
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Explicit dynamics drop test",
            "<h2>Drop Test Results</h2>",
            "banner warn\" id=\"drop-summary\"",
            "Impact verdict WITHHELD",
            "Safety status</th><td>Diagnostic",
            "Safety assessment reason",
            "Diagnostic safety factor</th><td>2.08",
            "Time stepping (energy balance)</th><td>Within 5% limit",
            "Peak von Mises stress</th><td>180 MPa",
            "Launch speed</th><td>4.429 m/s",
            "Observed impact speed</th><td>4.43 m/s",
            "Duration</th><td>2 ms",
            "Peak deceleration from averaged force</th><td>410 g",
            "Peak contact force (window average)</th><td>3200 N",
            "largest averages over the part's own short time",
            "<h2>Notes (1)</h2>\n<ul>\n<li>Leaves the floor at &lt;2 m/s</li>",
            "show instantaneous samples",
            "shows only that the time stepping was stable",
            "Energy balance error</th><td>1.2%",
            "id=\"drop-energy\"",
            "class=\"kinetic\"",
            "class=\"internal\"",
            "id=\"drop-stress\"",
            "2 ms (time)",
            "<h2>Drop test settings</h2>",
            "Drop height</th><td>1 m",
            "Floor clearance</th><td>0.5 mm",
            "A drop test needs no loads",
            "Explicit central-difference dynamics",
        ] {
            assert!(html.contains(needle), "drop report lacks `{needle}`");
        }
        for absent in ["Stress-jump error indicator", "id=\"sf-withheld\"", "Linear elastic, small-displacement analysis", "<td>Pull</td>"] {
            assert!(!html.contains(absent), "drop report shows `{absent}`");
        }
        assert!(!html.contains("banner ok") && !html.contains("singular"));
        assert!(safety_factor_withheld(&input(&st, &done, None, &info)));
        // A poor energy balance warns; no history draws no chart; no block says so.
        if let Some(d) = done.summary.drop_test.as_mut() {
            d.energy_balance_rel = 0.2;
            d.history.clear();
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("banner warn\" id=\"drop-summary\"") && html.contains("energy balance error is above 5%"));
        assert!(!html.contains("id=\"drop-energy\""));
        done.summary.drop_test = None;
        assert!(render_html_report(&input(&st, &done, None, &info)).contains("The worker reported no drop test results"));
        // Hostile histories never panic and never print NaN.
        let mut bad = drop_history();
        bad[1].kinetic_energy_j = f64::NAN;
        bad[2].time_s = f64::INFINITY;
        bad[0].max_von_mises_pa = -5.0;
        for svg in [drop_energy_svg(&bad), drop_stress_svg(&bad), drop_energy_svg(&[])] {
            assert!(svg.contains("</svg>") && !svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    #[test]
    fn impact_report_separates_contact_diagnostics_from_refinement_and_preserves_run_warnings() {
        let (st, mut done) = contact_drop();
        let info = info();
        let body = |id: &str, stress, sf| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 600,
            element_count: 300,
            max_displacement_m: 4e-5,
            max_von_mises_pa: stress,
            min_safety_factor: Some(sf),
            min_temperature_c: None,
            max_temperature_c: None,
        };
        done.summary.body_summaries = vec![body("Top", 40e6, 6.25), body("Base<x>", 180e6, 0.92)];
        done.summary.min_safety_factor = Some(0.92);
        let single = render_html_report(&input(&st, &done, None, &info));
        assert!(single.contains("Diagnostic Min SF") && single.contains("0.92 (diagnostic only)"));
        assert!(single.contains("Diagnostic safety factor</th><td>0.92"));
        assert!(!single.contains("banner ok"));

        let mut c = report(ConvergenceVerdict::Refining, true);
        let mut runs = Vec::new();
        for level in &c.levels {
            for (dt_scale, increments) in [(0.8, 300), (0.4, 600), (0.2, 1200)] {
                runs.push(fx_fea_types::ImpactRun {
                    mesh_label: level.label.clone(),
                    target_size_m: level.target_size_m,
                    element_count: level.element_count,
                    node_count: level.node_count,
                    dt_scale,
                    increments,
                    min_dt_s: dt_scale * 8e-6,
                    duration_s: 0.002,
                    energy_balance_rel: 0.012,
                    peak_von_mises_pa: 180e6,
                    min_safety_factor: Some(0.92),
                    floor_contact_detected: true,
                    peak_contact_force_n: 3200.0,
                    bodies: done.summary.body_summaries.clone(),
                    solve_hash: format!("{}-{}", level.label, increments),
                    warnings: vec![],
                });
            }
        }
        runs[0].warnings.push("Yield exceeded <Base>".into());
        runs[8].solve_hash.clone_from(&done.staleness.solve_hash);
        c.levels[1].solve_hash.clone_from(&runs[5].solve_hash);
        c.impact = Some(ImpactConvergence {
            runs,
            time_converged: true,
            mesh_converged: false,
            time_peak_change_rel: 0.01,
            mesh_peak_change_rel: 0.2,
            safety_factor_range: Some([0.92, 1.08]),
            threshold_ambiguous: true,
        });
        let report_input = input(&st, &done, Some(&c), &info);
        let html = render_html_report(&report_input);
        // Desktop export lacks the CLI's explicit base hash. Both must identify
        // the authored Medium solve, not the time-refined Medium solve.
        let cli_meta = ReportMeta::default().with_base_solve_hash("Medium-300");
        assert_eq!(html, render_html_report_with_meta(&report_input, &cli_meta));
        for text in [
            "Base / Medium solve hash</th><td>Medium-300</td>",
            "Base / Medium time-step fraction</th><td>0.8</td>",
            "Headline solve level</th><td>Fine mesh, smallest time-step fraction</td>",
            "Solve hash (Fine headline)</th><td>solve-hash-4</td>",
            "Impact safety — Unresolved",
            "Impact convergence study",
            "Peak force (window average, N)",
            "averaged over the part's own short time, the same on every mesh",
            "Numerical convergence alone cannot validate impact safety",
            "Mesh refinement</th><td>Unresolved",
            "Time-step refinement</th><td>Converged",
            "Yes — uncertainty reaches SF = 1",
            "0.92 to 1.08 (sampled runs only)",
            "Time-step fraction (of critical)</th><td>0.2",
            "Yield exceeded &lt;Base&gt;",
            "id=\"impact-body-peaks\"",
            "<td>9</td><td>Base&lt;x&gt;</td>",
            "<td>0.2</td><td>1200</td><td>1.6</td>",
            "WITHHELD — unresolved",
        ] {
            assert!(html.contains(text), "impact report missing {text}");
        }
        assert_eq!(html.matches("<td>180 MPa</td><td>0.04 mm</td></tr>").count(), 9);
        for text in ["<Base>", "singular", "banner ok", "6.25", "Diagnostic Min SF"] {
            assert!(!html.contains(text), "impact report leaked {text}");
        }
        let impact = c.impact.as_mut().unwrap();
        impact.threshold_ambiguous = false;
        impact.safety_factor_range = Some([1.02, 1.08]);
        let unresolved = render_html_report(&input(&st, &done, Some(&c), &info));
        assert!(unresolved.contains("Undetermined — refinement unresolved"));

        let drop = done.summary.drop_test.as_mut().unwrap();
        drop.floor_contact_detected = false;
        drop.observed_impact_speed_m_s = None;
        drop.peak_contact_force_n = 0.0;
        let no_contact = render_html_report(&input(&st, &done, None, &info));
        assert!(no_contact.contains("Impact safety — No contact"));
        assert!(!no_contact.contains("6.25") && !no_contact.contains("0.92") && !no_contact.contains("Diagnostic Min SF"));
    }

    #[test]
    fn psd_report_shows_sigma_levels_spectrum_and_modal_rms_instead_of_static_stress() {
        let mut st = study();
        st.analysis = WireAnalysisType::RandomVibration {
            direction: [0.0, 0.0, 1.0],
            damping_ratio: 0.02,
            psd_table: vec![[20.0, 0.0053], [150.0, 0.04], [1000.0, 0.04], [2000.0, 0.01]],
            log_log: true,
            max_modes: 15,
        };
        let mut done = completed();
        done.summary.min_safety_factor = Some(250.0 / 60.0);
        st.material.yield_pa = Some(100e6); // the stored fallback differs from the solved material
        done.summary.psd = Some(WirePsdSummary {
            direction: [0.0, 0.0, 1.0],
            modes_used: 3,
            input_rms_g: 6.06,
            max_disp_1sigma_m: 1e-5,
            max_disp_3sigma_m: 3e-5,
            max_von_mises_1sigma_pa: 20e6,
            max_von_mises_3sigma_pa: 60e6,
            modal_frequencies_hz: vec![120.0, 480.0, 910.0],
            modal_rms: vec![1e-5, 2e-6, 4e-7],
        });
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Random vibration (PSD) analysis",
            "<h2>Random Vibration (PSD) Results</h2>",
            "id=\"psd-summary\"",
            "3σ peak von Mises 60 MPa",
            "1σ RMS 20 MPa",
            "6.06 g RMS",
            "3 modes superposed",
            "Max displacement (1σ RMS)</th><td>0.01 mm",
            "Max displacement (3σ peak)</th><td>0.03 mm",
            "3σ safety factor against yield</th><td>4.1667",
            "id=\"psd-spectrum\"",
            "id=\"psd-modal-rms\"",
            "class=\"mode\"",
            "910 Hz",
            "<h2>Random vibration settings</h2>",
            "id=\"psd-table\"",
            "0.0053 g²/Hz",
            "Log–log",
            "base acceleration PSD drives the supports",
            "modal superposition",
        ] {
            assert!(html.contains(needle), "PSD report lacks `{needle}`");
        }
        for absent in ["Stress-jump error indicator", "Linear elastic, small-displacement analysis"] {
            assert!(!html.contains(absent), "PSD report shows `{absent}`");
        }
        done.summary.psd = None;
        assert!(render_html_report(&input(&st, &done, None, &info)).contains("The worker reported no random vibration results"));
        // Hostile spectra and modal lists never panic and never print NaN.
        for svg in [
            psd_spectrum_svg(&[[0.0, 0.01], [f64::NAN, 1.0], [100.0, -1.0], [200.0, f64::INFINITY]]),
            psd_spectrum_svg(&[[20.0, 0.01]]),
            modal_rms_svg(&[1.0, f64::NAN], &[f64::INFINITY, 2.0, 3.0]),
            modal_rms_svg(&[], &[]),
        ] {
            assert!(svg.contains("</svg>") && !svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    #[test]
    fn chart_log10_matches_powers_of_ten_and_refuses_non_positive() {
        for (v, want) in [(1.0, 0.0), (10.0, 1.0), (1e-3, -3.0), (2000.0, 3.301_029_995_663_981), (0.04, -1.397_940_008_672_037_6)] {
            let got = chart_log10(v).unwrap();
            assert!((got - want).abs() < 1e-9, "log10({v}) = {got}, want {want}");
        }
        for v in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(chart_log10(v), None);
        }
    }

    #[test]
    fn nonlinear_report_notes_arc_length_and_bolt_preload() {
        let mut st = study();
        st.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.1,
            max_increments: 60,
            line_search: false,
            arc_length: Some(fx_fea_types::WireArcLength { spherical: true, max_load_factor: 2.5 }),
            preload_loads: Vec::new(),
        };
        let done = completed();
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("Arc-length (Riks), spherical constraint, stops at λ = 2.5"), "riks not noted");
        let mut partial = done.clone();
        partial.summary.nonlinear = Some(nonlinear_summary(1.25, false));
        let partial_input = input(&st, &partial, None, &info);
        assert!(safety_factor_withheld(&partial_input));
        let html = render_html_report(&partial_input);
        assert!(html.contains("Stopped at 50% of the load"));
        assert!(html.contains("Safety status</th><td>Unavailable"));
        assert!(html.contains("Safety factor</th><td>WITHHELD — unavailable"));
        assert!(!html.contains("Full load reached") && !html.contains("2.08 (minimum over the whole model)"));
        st.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.25,
            max_increments: 40,
            line_search: false,
            arc_length: None,
            preload_loads: vec!["Pull".into()],
        };
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in ["Load increments (Newton–Raphson)", "Bolt preload loads</th><td>Pull", "Preloads ramp 0 → 100% over λ 0 → 0.5"] {
            assert!(html.contains(needle), "preload report lacks `{needle}`");
        }
        st.analysis = WireAnalysisType::nonlinear_default();
        assert!(!render_html_report(&input(&st, &done, None, &info)).contains("Bolt preload"));
    }

    fn cfd_summary() -> WireCfdSummary {
        let line = |y: f64| WireStreamline {
            points_m: vec![[-0.02, y, 0.0], [0.0, y + 0.002, 0.001], [0.02, y + 0.003, 0.002], [0.05, y, 0.0]],
            speed_m_s: vec![1.0, 1.4, 1.2, 1.0],
        };
        WireCfdSummary {
            mode: WireFlowMode::External,
            grid_dims: [48, 24, 20],
            cell_size_m: 0.002,
            fluid_cells: 21_000,
            steps_run: 900,
            steady_converged: true,
            smagorinsky_enabled: None,
            max_velocity_m_s: 1.42,
            mean_inlet_pressure_pa: 0.8,
            mean_outlet_pressure_pa: 0.0,
            pressure_drop_pa: 0.8,
            drag_force_n: 0.012,
            lift_force_n: 0.001,
            total_force_n: [0.012, 0.0, -0.001],
            reynolds_number: 3300.0,
            min_temperature_c: Some(20.0),
            max_temperature_c: Some(48.2),
            max_solid_temperature_c: Some(48.2),
            streamlines: vec![line(-0.01), line(0.0), line(0.01)],
            convergence: None,
            fluid_conductivity_factor: Some(31.5),
        }
    }

    #[test]
    fn cfd_step_limit_feedback_uses_the_recorded_count_and_preserves_force_residuals() {
        let mut st = study();
        st.analysis = WireAnalysisType::cfd_default();
        let done = completed();
        let mut c = cfd_summary();
        c.streamlines.clear();
        c.steady_converged = false;
        let cap = u64::from(crate::CFD_STEPS_RANGE.1);
        let render = |c: &WireCfdSummary| {
            let mut html = String::new();
            cfd_results(&mut html, &st, &done.summary, c);
            html
        };
        // Older summaries have no stopping criterion or residuals. Their step count
        // can exceed the current limit and is wider than the input setting.
        for steps in [cap - 1, cap, u64::MAX] {
            c.steps_run = steps;
            let html = render(&c);
            assert!(html.contains(&format!("Not converged after {steps} steps")));
            assert_eq!(html.contains("Increase Max Steps"), steps < cap);
            assert_eq!(html.contains("boundary conditions"), steps >= cap);
            assert!(!html.contains("steady state") && !html.contains("largest residual"));
        }
        c.steps_run = cap;
        c.convergence = Some(fx_fea_types::WireCfdConvergence {
            stop_reason: fx_fea_types::WireCfdStopReason::StepLimit,
            tolerance: 1e-3,
            window_steps: 95,
            averaged: true,
            residuals: vec![fx_fea_types::WireCfdResidual { quantity: "drag".into(), value: 0.017, window_steps: None }],
        });
        let html = render(&c);
        assert!(html.contains("time averages did not converge") && html.contains("largest residual 1.7e-2 (time-averaged drag; tolerance 1e-3)"));
        assert!(html.contains("boundary conditions") && html.contains("finer grid"));
        assert!(!html.contains("Increase Max Steps") && !html.contains("steady state"));
        c.steady_converged = true;
        c.convergence.as_mut().unwrap().stop_reason = fx_fea_types::WireCfdStopReason::Steady;
        c.convergence.as_mut().unwrap().residuals[0].value = 0.0001;
        let html = render(&c);
        assert!(html.contains("time averages converged") && !html.contains("boundary conditions") && !html.contains("steady state"));
    }

    #[test]
    fn cfd_report_shows_forces_grid_temperatures_and_streamlines_instead_of_stress() {
        let mut st = study();
        st.analysis = WireAnalysisType::CfdFlow {
            mode: WireFlowMode::External,
            flow_axis: WireFlowAxis::PlusX,
            inlet_velocity_m_s: 1.0,
            outlet_pressure_pa: 0.0,
            fluid_density_kg_m3: 1.204,
            fluid_viscosity_pa_s: 1.825e-5,
            fluid_conductivity_w_m_k: 0.0257,
            fluid_specific_heat_j_kg_k: 1007.0,
            cell_size_m: 0.0,
            max_steps: 1500,
            thermal_coupling: true,
            inlet_temp_c: 20.0,
            solid_heat_power_w: 5.0,
            turbulence: true,
            inlet_faces: Vec::new(),
            outlet_faces: Vec::new(),
            inlet_face_refs: Vec::new(),
            outlet_face_refs: Vec::new(),
        };
        let mut done = completed();
        done.summary.cfd = Some(cfd_summary());
        let info = info();
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "CFD airflow &amp; conjugate heat transfer",
            "<h2>CFD Airflow &amp; Conjugate Heat Transfer</h2>",
            "banner ok\" id=\"cfd-summary\"",
            "Drag F<sub>D</sub> 0.012 N",
            "Re = 3300",
            "Turbulence model used</th><td>Not recorded",
            "Flow mode</th><td>External Wind Tunnel",
            "Grid dimensions</th><td>48 × 24 × 20 cells",
            "Cell size</th><td>2 mm",
            "Converged after 900 steps",
            "Max velocity</th><td>1.42 m/s",
            "Pressure drop ΔP</th><td>0.8 Pa",
            "Drag F_D</th><td>0.012 N",
            "Transverse force magnitude</th><td>0.001 N",
            "Fluid force (X, Y, Z)</th><td>(0.012, 0, -0.001) N",
            "Fluid and solid temperature range</th><td>20 °C / 48.2 °C",
            "Max Solid °C</th><td>48.2 °C (indicative only)",
            "id=\"cfd-temperature-indicative\"",
            "factor of 31.5×",
            "id=\"cfd-streamlines-top\"",
            "id=\"cfd-streamlines-side\"",
            "X–Y plane",
            "X–Z plane",
            "class=\"streamline\"",
            "<h2>CFD settings</h2>",
            "Flow direction</th><td>+X",
            "Smagorinsky (LES)",
            "Solid heat power</th><td>5 W",
            "A CFD study needs no supports or loads",
            "Incompressible flow",
        ] {
            assert!(html.contains(needle), "CFD report lacks `{needle}`");
        }
        for absent in
            ["Stress-jump error indicator", "id=\"sf-withheld\"", "Linear elastic, small-displacement analysis", "<td>Pull</td>", "Peak von Mises"]
        {
            assert!(!html.contains(absent), "CFD report shows `{absent}`");
        }

        // The automatic model and the actual stopping test are result properties.
        assert!(!html.contains("steady state reached"), "an older summary omitted the convergence method");
        if let WireAnalysisType::CfdFlow { turbulence, .. } = &mut st.analysis {
            *turbulence = false;
        }
        let c = done.summary.cfd.as_mut().unwrap();
        c.smagorinsky_enabled = Some(true);
        c.convergence = Some(fx_fea_types::WireCfdConvergence {
            stop_reason: fx_fea_types::WireCfdStopReason::Steady,
            tolerance: 0.01,
            window_steps: 95,
            averaged: true,
            residuals: vec![fx_fea_types::WireCfdResidual { quantity: "drag".into(), value: 0.002, window_steps: None }],
        });
        let mean = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Turbulence model requested</th><td>No explicit request",
            "Turbulence model used</th><td>Smagorinsky (LES)",
            "time averages converged",
            "Time-average convergence",
            "time-averaged drag",
        ] {
            assert!(mean.contains(needle), "time-averaged CFD report lacks {needle}");
        }
        for absent in ["steady state reached", "Steady convergence", "Steady incompressible", "None (laminar)"] {
            assert!(!mean.contains(absent), "a mean cannot establish {absent}");
        }
        let c = done.summary.cfd.as_mut().unwrap();
        c.steady_converged = false;
        c.convergence.as_mut().unwrap().stop_reason = fx_fea_types::WireCfdStopReason::StepLimit;
        assert!(!mean.contains("Force comparison interval"));
        let record = c.convergence.as_mut().unwrap();
        record.window_steps = 250;
        record.residuals = vec![
            fx_fea_types::WireCfdResidual { quantity: "velocity".into(), value: 0.0005, window_steps: None },
            fx_fea_types::WireCfdResidual { quantity: "total force vector".into(), value: 0.002, window_steps: Some(750) },
        ];
        let incomplete = render_html_report(&input(&st, &done, None, &info));
        assert!(incomplete.contains("Force comparison interval</th><td>750 steps"));
        assert!(incomplete.contains("Velocity comparison interval</th><td>250 steps"));
        assert!(incomplete.contains("time averages did not converge") && incomplete.contains("Increase Max Steps"));
        assert!(!incomplete.contains("coarsen the grid"));

        // An internal, isothermal, unconverged flow along -Y: pressure drop first, a warning, no
        // temperatures, and planes through Y.
        if let WireAnalysisType::CfdFlow { mode, flow_axis, thermal_coupling, inlet_faces, outlet_faces, .. } = &mut st.analysis {
            *inlet_faces = vec!["F3:<in>".into()];
            *outlet_faces = vec!["F4:out".into(), "F5:out".into()];
            *mode = WireFlowMode::Internal;
            *flow_axis = WireFlowAxis::MinusY;
            *thermal_coupling = false;
        }
        if let Some(c) = done.summary.cfd.as_mut() {
            c.mode = WireFlowMode::Internal;
            c.smagorinsky_enabled = Some(false);
            c.steady_converged = false;
            c.convergence = Some(fx_fea_types::WireCfdConvergence {
                stop_reason: fx_fea_types::WireCfdStopReason::StepLimit,
                tolerance: 1e-3,
                window_steps: 904,
                averaged: false,
                residuals: vec![fx_fea_types::WireCfdResidual { quantity: "wall force".into(), value: 4.6e-3, window_steps: None }],
            });
            c.min_temperature_c = None;
            c.max_temperature_c = None;
            c.max_solid_temperature_c = None;
        }
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(!html.contains("cfd-temperature-indicative"), "no part temperature, no note");
        for needle in [
            "<td>F3:&lt;in&gt;</td>",
            "<td>F4:out, F5:out</td>",
            "banner warn\" id=\"cfd-summary\"",
            "Pressure drop ΔP 0.8 Pa",
            "Internal Duct",
            "did not reach a steady state",
            "Turbulence model used</th><td>No subgrid model",
            "Not converged after 900 steps, largest residual 4.6e-3 (wall force; tolerance 1e-3)",
            "Y–X plane",
            "Y–Z plane",
        ] {
            assert!(html.contains(needle), "internal CFD report lacks `{needle}`");
        }
        for absent in ["Fluid °C", "Solid °C", "Solid heat power"] {
            assert!(!html.contains(absent), "isothermal CFD report shows `{absent}`");
        }
        // No streamlines draw no plot; no block says so.
        if let Some(c) = done.summary.cfd.as_mut() {
            c.streamlines.clear();
        }
        assert!(!render_html_report(&input(&st, &done, None, &info)).contains("cfd-streamlines"));
        done.summary.cfd = None;
        assert!(render_html_report(&input(&st, &done, None, &info)).contains("The worker reported no CFD results"));

        // Hostile streamlines never panic and never print NaN.
        let hostile = vec![
            WireStreamline { points_m: vec![[f64::NAN, 0.0, 0.0], [f64::INFINITY, 1.0, 2.0], [0.0, 0.0, 0.0]], speed_m_s: vec![f64::NAN] },
            WireStreamline { points_m: Vec::new(), speed_m_s: vec![1.0, 2.0] },
            WireStreamline { points_m: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]], speed_m_s: vec![-1.0, f64::INFINITY] },
        ];
        let long = WireStreamline { points_m: (0..5000).map(|i| [f64::from(i) * 1e-4, 0.0, 0.0]).collect(), speed_m_s: vec![1.0; 5000] };
        for svg in [
            cfd_streamlines_svg("a", &hostile, 0, 1),
            cfd_streamlines_svg("b", &[], 2, 0),
            cfd_streamlines_svg("c", &hostile, 7, 9),
            cfd_streamlines_svg("d", std::slice::from_ref(&long), 0, 2),
        ] {
            assert!(svg.contains("</svg>") && !svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }

    #[test]
    fn report_safety_factor_keeps_whole_model_minimum_and_withholds_incomplete_strength() {
        let (st, mut done, info) = (study(), completed(), info());
        let body = |id: &str, stress: f64, sf: Option<f64>| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 400,
            element_count: 200,
            max_displacement_m: 1e-5,
            max_von_mises_pa: stress,
            min_safety_factor: sf,
            min_temperature_c: None,
            max_temperature_c: None,
        };

        // B1: Second body is weaker (0.4761 vs 1.7423) and convergence tracked a probe with higher
        // candidate factor (3.2851). The headline safety factor must stay at the whole-model 0.4761.
        done.summary.min_safety_factor = Some(0.4761);
        done.summary.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("WeakBar", 105.0e6, Some(0.4761))];
        let mut probe_conv = report(ConvergenceVerdict::Converged, false);
        probe_conv.tracked_target = Some("probe at (75.000, 10.000, 5.000) mm".into());
        probe_conv.safety_factor = Some(3.2851);
        let html = render_html_report(&input(&st, &done, Some(&probe_conv), &info));
        assert!(html.contains("<th>Safety factor</th><td>0.4761 (minimum over the whole model)</td>"), "whole-model SF expected: {html}");
        assert!(!html.contains("3.2851"), "probe candidate factor must not leak into report");

        // Body order reversal keeps the same whole-model minimum.
        done.summary.body_summaries.reverse();
        let reversed = render_html_report(&input(&st, &done, Some(&probe_conv), &info));
        assert!(reversed.contains("<th>Safety factor</th><td>0.4761 (minimum over the whole model)</td>"));

        // B3: A stressed body without yield strength withholds the headline safety factor even if
        // an older summary still carried a partial aggregate, and names the missing body.
        done.summary.min_safety_factor = Some(1.7423);
        done.summary.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("UnratedBar", 105.0e6, None)];
        let missing_html = render_html_report(&input(&st, &done, None, &info));
        assert!(
            missing_html.contains("<th>Safety factor</th><td>— (withheld: missing yield strength for stressed body: UnratedBar)</td>"),
            "missing coverage must withhold aggregate and name UnratedBar: {missing_html}"
        );
        assert!(!missing_html.contains("1.7423 (minimum over the whole model)"));

        // B3 zero-stress distinction: an unstressed body without yield strength does NOT withhold
        // the whole-model safety factor of the stressed body.
        done.summary.body_summaries[1].max_von_mises_pa = 0.0;
        let zero_stress_body_html = render_html_report(&input(&st, &done, None, &info));
        assert!(
            zero_stress_body_html.contains("<th>Safety factor</th><td>1.7423 (minimum over the whole model)</td>"),
            "zero-stress body without yield must not withhold overall SF: {zero_stress_body_html}"
        );

        // Single-body zero stress vs missing yield strength are distinct.
        let mut zero_single = completed();
        zero_single.summary.max_von_mises_pa = 0.0;
        zero_single.summary.min_safety_factor = None;
        let zero_html = render_html_report(&input(&st, &zero_single, None, &info));
        assert!(zero_html.contains("<th>Safety factor</th><td>— (zero stress)</td>"));

        let mut no_yield_st = study();
        no_yield_st.material.yield_pa = None;
        let mut no_yield_done = completed();
        no_yield_done.summary.min_safety_factor = None;
        let no_yield_html = render_html_report(&input(&no_yield_st, &no_yield_done, None, &info));
        assert!(no_yield_html.contains("<th>Safety factor</th><td>— (no yield strength)</td>"));

        // PSD report also withholds 3σ safety factor when a stressed body lacks yield strength.
        let mut psd_st = study();
        psd_st.analysis = WireAnalysisType::RandomVibration {
            direction: [0.0, 0.0, 1.0],
            damping_ratio: 0.02,
            psd_table: vec![[20.0, 0.01], [200.0, 0.01]],
            log_log: true,
            max_modes: 10,
        };
        let mut psd_done = completed();
        psd_done.summary.min_safety_factor = Some(4.1667);
        psd_done.summary.body_summaries = vec![body("SteelBar", 60e6, Some(4.1667)), body("UnratedBar", 30e6, None)];
        psd_done.summary.psd = Some(WirePsdSummary {
            direction: [0.0, 0.0, 1.0],
            modes_used: 2,
            input_rms_g: 5.0,
            max_disp_1sigma_m: 1e-5,
            max_disp_3sigma_m: 3e-5,
            max_von_mises_1sigma_pa: 20e6,
            max_von_mises_3sigma_pa: 60e6,
            modal_frequencies_hz: vec![100.0, 250.0],
            modal_rms: vec![1e-5, 2e-6],
        });
        let psd_html = render_html_report(&input(&psd_st, &psd_done, None, &info));
        assert!(psd_html.contains("3σ safety factor against yield</th><td>— (withheld: missing yield strength for stressed body: UnratedBar)</td>"));
        assert!(!psd_html.contains("3σ safety factor against yield</th><td>4.1667</td>"));

        // Explicit write_html_report replaces atomically.
        let dir = std::env::temp_dir().join(format!("fx-fea-report-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("explicit.html");
        write_html_report(&input(&st, &zero_single, None, &info), &path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("— (zero stress)"));
        write_html_report(&input(&no_yield_st, &no_yield_done, None, &info), &path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("— (no yield strength)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h1_withheld_singularity_suppresses_per_body_safety_factors() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireBodySummary};
        let mut st = study();
        st.bodies = vec![
            FeaStudyBody {
                key: FeaBodyKey { definition: "LBracket".into(), occurrence_path: Vec::new() },
                label: "LBracket".into(),
                use_cad_material: false,
                material: Some(st.material.clone()),
                mesh: None,
                shell: None,
            },
            FeaStudyBody {
                key: FeaBodyKey { definition: "TipBlock".into(), occurrence_path: Vec::new() },
                label: "TipBlock".into(),
                use_cad_material: false,
                material: Some(WireMaterial { name: "Aluminum".into(), young_pa: 70e9, yield_pa: Some(150e6), ..st.material.clone() }),
                mesh: None,
                shell: None,
            },
        ];
        let mut done = completed();
        done.bodies = vec!["LBracket".into(), "TipBlock".into()];
        done.summary.body_summaries = vec![
            WireBodySummary {
                id: "LBracket".into(),
                node_count: 3730,
                element_count: 2068,
                max_displacement_m: 3.025e-4,
                max_von_mises_pa: 266.1e6,
                min_safety_factor: Some(0.9395),
                min_temperature_c: None,
                max_temperature_c: None,
            },
            WireBodySummary {
                id: "TipBlock".into(),
                node_count: 1341,
                element_count: 751,
                max_displacement_m: 4.992e-4,
                max_von_mises_pa: 55.18e6,
                min_safety_factor: Some(2.7184),
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        let mats = vec![("LBracket".to_owned(), st.material.clone(), false), ("TipBlock".to_owned(), st.bodies[1].material.clone().unwrap(), false)];
        let conv = report(ConvergenceVerdict::ProbablySingular, true);
        let info = info();
        let html = render_html_report(&HtmlReportInput { body_materials: &mats, ..input(&st, &done, Some(&conv), &info) });
        assert!(html.contains("WITHHELD (probable singularity)"), "body table must mark per-body SF withheld");
        assert!(html.contains("id=\"body-sf-withheld-note\""));
        assert!(!html.contains("<td>0.9395</td>"), "suspect part bare SF 0.9395 must not leak in body table");
        assert!(!html.contains("<td>2.7184</td>"), "adjacent part bare SF 2.7184 must not leak while singular");
    }

    #[test]
    fn h2_convergence_report_shows_fine_and_base_solve_hashes_and_effective_fine_sizes() {
        let mut st = study();
        st.mesh.target_size_m = Some(0.005);
        st.mesh.local_sizes =
            vec![WireLocalMeshSize { name: "ClampRef".into(), face_names: vec!["F1:-x".into()], face_refs: Vec::new(), target_size_m: 0.003 }];
        let mut done = completed();
        done.staleness.solve_hash = "fine-hash-6a3d6127".into();
        done.summary.job_id = "fine-hash-6a3d6127".into();
        let mut conv = report(ConvergenceVerdict::Converged, false);
        conv.levels[0].target_size_m = 0.0075;
        conv.levels[0].solve_hash = "coarse-hash-426d".into();
        conv.levels[1].target_size_m = 0.005;
        conv.levels[1].solve_hash = "base-med-hash-e221c5c8".into();
        conv.levels[2].target_size_m = 0.00325;
        conv.levels[2].solve_hash = "fine-hash-6a3d6127".into();
        let info = info();
        let html = render_html_report(&input(&st, &done, Some(&conv), &info));
        for needle in [
            "id=\"headline-source\"",
            "Fine</strong> mesh convergence level",
            "Headline mesh level</th><td>Fine (mesh convergence study)",
            "Target element size (effective Fine mesh)</th><td>3.25 mm (base/Medium: 5 mm)",
            "Local size “ClampRef”</th><td>1.95 mm (Fine; base 3 mm) on F1:-x",
            "Headline solve level</th><td>Fine (mesh convergence study)",
            "Solve hash (Fine headline)</th><td>fine-hash-6a3d6127",
            "Base / Medium solve hash</th><td>base-med-hash-e221c5c8",
        ] {
            assert!(html.contains(needle), "H2 convergence report lacks `{needle}`");
        }
    }

    #[test]
    fn h3_filtered_modal_report_labels_range_omits_zero_body_stress_and_qualifies_participation() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireBodySummary};
        let mut st = study();
        st.analysis = WireAnalysisType::Modal { modes: 6, min_hz: Some(2000.0), max_hz: None };
        st.bodies = vec![
            FeaStudyBody {
                key: FeaBodyKey { definition: "PartA".into(), occurrence_path: Vec::new() },
                label: "PartA".into(),
                use_cad_material: false,
                material: Some(st.material.clone()),
                mesh: None,
                shell: None,
            },
            FeaStudyBody {
                key: FeaBodyKey { definition: "PartB".into(), occurrence_path: Vec::new() },
                label: "PartB".into(),
                use_cad_material: false,
                material: Some(WireMaterial { name: "Aluminum".into(), young_pa: 70e9, ..st.material.clone() }),
                mesh: None,
                shell: None,
            },
        ];
        let mut done = modal_completed();
        done.bodies = vec!["PartA".into(), "PartB".into()];
        done.summary.body_summaries = vec![
            WireBodySummary {
                id: "PartA".into(),
                node_count: 673,
                element_count: 300,
                max_displacement_m: 0.0,
                max_von_mises_pa: 0.0,
                min_safety_factor: None,
                min_temperature_c: None,
                max_temperature_c: None,
            },
            WireBodySummary {
                id: "PartB".into(),
                node_count: 728,
                element_count: 323,
                max_displacement_m: 0.0,
                max_von_mises_pa: 0.0,
                min_safety_factor: None,
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        if let Some(m) = done.summary.modal.as_mut() {
            m.modes = vec![fx_fea_types::WireModeInfo {
                mode_number: 1,
                frequency_hz: 3619.4315,
                eigenvalue: 5.17e8,
                is_rigid_body: false,
                participation: [0.0; 3],
                effective_mass_kg: [0.0; 3],
                effective_mass_ratio: [0.0; 3],
                rotation_participation: [0.0; 3],
                rotation_effective_mass: [0.0; 3],
            }];
            m.cumulative_mass_ratio = [0.0; 3];
            m.rigid_body_mode_count = 0;
        }
        let mats = vec![("PartA".to_owned(), st.material.clone(), false), ("PartB".to_owned(), st.bodies[1].material.clone().unwrap(), false)];
        let info = info();
        let html = render_html_report(&HtmlReportInput { body_materials: &mats, ..input(&st, &done, None, &info) });
        assert!(html.contains("First mode in requested range (≥ 2000 Hz): 3619.4315 Hz"), "filtered modal banner: {html}");
        assert!(!html.contains("First elastic natural frequency"), "must not call filtered mode the lowest elastic natural frequency");
        assert!(html.contains("id=\"modal-participation-note\"") && html.contains("excluded by the frequency filter"));
        assert!(!html.contains("<th>Peak Stress</th>") && !html.contains("<td>0 MPa</td>") && !html.contains("<td>0 mm</td>"));

        // Both min_hz and max_hz set -> range bracket notation.
        st.analysis = WireAnalysisType::Modal { modes: 6, min_hz: Some(2000.0), max_hz: Some(5000.0) };
        let html_band = render_html_report(&HtmlReportInput { body_materials: &mats, ..input(&st, &done, None, &info) });
        assert!(html_band.contains("First mode in [2000, 5000 Hz]: 3619.4315 Hz"));
    }

    #[test]
    fn h4_reports_two_material_assembly_by_body_and_shell_element_family() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireBodySummary, WireFaceRef, WireShellSection};
        let info = info();

        // 1. Two-material assembly with explicit overrides (study.use_cad_material == true,
        //    body overrides set -> must NEVER print "Fallback: the CAD body has no material").
        let mut st = study();
        st.use_cad_material = true;
        let alu = WireMaterial { name: "Aluminum".into(), young_pa: 70e9, yield_pa: Some(150e6), ..st.material.clone() };
        st.bodies = vec![
            FeaStudyBody {
                key: FeaBodyKey { definition: "LBracket".into(), occurrence_path: Vec::new() },
                label: "LBracket".into(),
                use_cad_material: false,
                material: Some(st.material.clone()),
                mesh: Some(WireMeshSettings { target_size_m: Some(0.004), ..WireMeshSettings::default() }),
                shell: None,
            },
            FeaStudyBody {
                key: FeaBodyKey { definition: "TipBlock".into(), occurrence_path: Vec::new() },
                label: "TipBlock".into(),
                use_cad_material: false,
                material: Some(alu.clone()),
                mesh: None,
                shell: None,
            },
        ];
        st.constraints = vec![WireConstraint::Fixed {
            name: "TopClamp".into(),
            face_names: Vec::new(),
            face_refs: vec![WireFaceRef { body: 0, face: "F2:+y".into() }],
        }];
        st.loads = vec![WireLoad::ForceOnFaces {
            name: "TipLoad".into(),
            face_names: Vec::new(),
            face_refs: vec![WireFaceRef { body: 1, face: "F4:+x".into() }],
            force_n: [0.0, -500.0, 0.0],
        }];
        st.mesh.local_sizes = vec![WireLocalMeshSize {
            name: "CornerRef".into(),
            face_names: Vec::new(),
            face_refs: vec![WireFaceRef { body: 0, face: "F1:+y".into() }],
            target_size_m: 0.003,
        }];
        let mut done = completed();
        done.bodies = vec!["LBracket".into(), "TipBlock".into()];
        done.summary.body_summaries = vec![
            WireBodySummary {
                id: "LBracket".into(),
                node_count: 300,
                element_count: 150,
                max_displacement_m: 1e-4,
                max_von_mises_pa: 100e6,
                min_safety_factor: Some(2.5),
                min_temperature_c: None,
                max_temperature_c: None,
            },
            WireBodySummary {
                id: "TipBlock".into(),
                node_count: 200,
                element_count: 100,
                max_displacement_m: 2e-4,
                max_von_mises_pa: 50e6,
                min_safety_factor: Some(3.0),
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        let mats = vec![("LBracket".to_owned(), st.material.clone(), false), ("TipBlock".to_owned(), alu, false)];
        let html = render_html_report(&HtmlReportInput { material_from_cad: false, body_materials: &mats, ..input(&st, &done, None, &info) });
        assert!(!html.contains("Fallback: the CAD body has no material"), "explicit body overrides must never be labeled fallback");
        assert!(!html.contains("face_refs ="), "face_refs must not dump raw JSON into Values column");
        for needle in [
            "id=\"material-table\"",
            "<td>LBracket</td><td>Steel</td><td>Body override</td>",
            "<td>TipBlock</td><td>Aluminum</td><td>Body override</td>",
            "<td>LBracket :: F2:+y</td>",
            "<td>TipBlock :: F4:+x</td>",
            "Local size “CornerRef”</th><td>3 mm on LBracket :: F1:+y",
            "Mesh override (LBracket)</th><td>target 4 mm, Quadratic (Tet10)",
        ] {
            assert!(html.contains(needle), "H4 assembly report lacks `{needle}`");
        }

        // 2. Shell study: must show Shell (Tri3) / DKT/MITC and NEVER "Tet10".
        let mut sh = study();
        sh.shell = Some(WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.5 });
        let sh_done = completed();
        let sh_html = render_html_report(&input(&sh, &sh_done, None, &info));
        assert!(sh_html.contains("elements (Shell (Tri3))"), "shell summary row must name Shell (Tri3)");
        assert!(sh_html.contains("Element family</th><td>Thin-wall shell (DKT/MITC triangular shell, 6 DOF/node)"));
        assert!(!sh_html.contains("Tet10"), "shell report must NEVER label shell elements as Tet10");
    }

    #[test]
    fn h5_records_effective_curve_tolerance_relative_and_absolute() {
        let (st, done, info) = (study(), completed(), info());
        let rel01 = render_html_report_with_meta(
            &input(&st, &done, None, &info),
            &ReportMeta::with_curve_tolerance(solidcraft_exchange::Tolerance::Relative(0.01)),
        );
        let rel05 = render_html_report_with_meta(
            &input(&st, &done, None, &info),
            &ReportMeta::with_curve_tolerance(solidcraft_exchange::Tolerance::Relative(0.05)),
        );
        let abs05 = render_html_report_with_meta(
            &input(&st, &done, None, &info),
            &ReportMeta::with_curve_tolerance(solidcraft_exchange::Tolerance::Absolute(0.05)),
        );
        assert!(rel01.contains("Geometry curve tolerance</th><td>Relative 0.01</td>"));
        assert!(rel05.contains("Geometry curve tolerance</th><td>Relative 0.05</td>"));
        assert!(abs05.contains("Geometry curve tolerance</th><td>Absolute 0.05 mm</td>"));
        assert_ne!(rel01, rel05);
    }

    #[test]
    fn b1_drop_report_shows_active_velocity_inputs_and_handles_no_floor_contact() {
        let info = info();
        let mut st = study();
        st.analysis = WireAnalysisType::DropTest {
            drop_height_m: 1.0,
            initial_velocity_m_s: [1.0, 0.0, 0.0],
            velocity_mode: Some(WireDropVelocityMode::ReplaceDropHeight),
            floor_normal: [0.0, 0.0, 1.0],
            floor_offset_m: 0.0005,
            floor_friction: 0.2,
            duration_s: 0.002,
            frames: 10,
            dt_scale: 0.85,
            nonlinear_geometry: true,
        };
        let mut done = completed();
        done.summary.drop_test = Some(WireDropSummary {
            impact_velocity_m_s: 1.001,
            duration_s: 0.002,
            increments: 400,
            min_dt_s: 5e-6,
            peak_von_mises_pa: 0.0,
            peak_displacement_m: 0.002,
            peak_contact_force_n: 0.0,
            peak_deceleration_g: 0.0,
            energy_balance_rel: 0.0,
            history: Vec::new(),
            launch_speed_m_s: Some(1.0),
            observed_impact_speed_m_s: None,
            floor_contact_detected: false,
        });
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Replace drop height (explicit launch velocity only)",
            "Launch velocity</th><td>(1, 0, 0) m/s",
            "Drop height</th><td>Inactive (replaced by explicit launch velocity)",
            "Launch speed</th><td>1 m/s",
            "Observed impact speed</th><td>No floor contact during simulated interval",
            "Safety status</th><td>No contact",
            "banner warn\" id=\"drop-summary\"",
        ] {
            assert!(html.contains(needle), "B1 no-contact replace-mode report lacks `{needle}`");
        }
        assert!(!html.contains("Drop height</th><td>1 m</td>"), "inactive drop height must not appear as active");
        assert!(!html.contains("Diagnostic safety factor") && !html.contains("2.08") && !html.contains("singular"));
    }

    #[test]
    fn b3_and_b5_fatigue_report_shows_design_life_endurance_and_per_body_breakdown() {
        use fx_fea_types::{WireFatigueBodySummary, WireFatigueSummary, WireMeanStressCorrection};
        let (st, mut done, info) = (study(), completed(), info());
        done.summary.fatigue = Some(WireFatigueSummary {
            cycle: None,
            load_ratio: 0.0,
            mean_stress: WireMeanStressCorrection::Soderberg,
            min_life_cycles: 149_448.0,
            max_damage: 0.0669,
            min_fatigue_sf: 1.35,
            design_cycles: 10_000.0,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.8),
            body_results: vec![
                WireFatigueBodySummary {
                    body_name: "SteelBar".into(),
                    max_von_mises_pa: 150e6,
                    max_stress_amplitude_pa: 75e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 1.87,
                    endurance_safety_factor: Some(1.87),
                    yield_pa: Some(250e6),
                    uts_pa: Some(400e6),
                },
                WireFatigueBodySummary {
                    body_name: "SoftSpacer".into(),
                    max_von_mises_pa: 1e3,
                    max_stress_amplitude_pa: 500.0,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 999.0,
                    endurance_safety_factor: Some(999.0),
                    yield_pa: Some(30e6),
                    uts_pa: Some(60e6),
                },
            ],
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        });
        let html = render_html_report(&input(&st, &done, None, &info));
        for needle in [
            "Safety factor (at 10000 cycles)</th><td>1.35",
            "Infinite-life endurance SF</th><td>0.8",
            "id=\"fatigue-body-table\"",
            "<td>SteelBar</td>",
            "<td>250 MPa / 400 MPa</td>",
            "<td>SoftSpacer</td>",
            "<td>30 MPa / 60 MPa</td>",
        ] {
            assert!(html.contains(needle), "B3/B5 fatigue report lacks `{needle}`");
        }
    }

    #[test]
    fn b10_and_b13_thermal_report_handles_uniform_negligible_heat_and_boundary_heat_flows() {
        use fx_fea_types::WireBoundaryHeatFlow;
        let mut st = study();
        st.analysis = WireAnalysisType::Thermal;
        let info = info();

        // 1. Uniform-temperature bar (35 °C on both ends, heat_flow_negligible = true):
        //    no spurious "%" error and no mesh-refinement alert!
        let mut uniform_done = completed();
        uniform_done.summary.thermal = Some(WireThermalSummary {
            min_temperature_c: 35.0,
            max_temperature_c: 35.0,
            max_heat_flux_w_m2: 1.8e-8,
            total_heat_in_w: 2.47e-13,
            total_heat_out_w: 1.16e-12,
            heat_balance_error_rel: 0.0,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(9.13e-13),
            heat_flow_negligible: true,
            boundary_heat_flows: vec![
                WireBoundaryHeatFlow { name: "End-".into(), net_heat_w: 2.47e-13 },
                WireBoundaryHeatFlow { name: "End+".into(), net_heat_w: -1.16e-12 },
            ],
        });
        let uniform_html = render_html_report(&input(&st, &uniform_done, None, &info));
        assert!(uniform_html.contains("banner ok\" id=\"thermal-summary\""));
        assert!(uniform_html.contains("No appreciable net heat flow"));
        assert!(uniform_html.contains("Heat balance residual</th><td>9.1300e-13 W (negligible net heat flow"));
        assert!(!uniform_html.contains("Heat balance error is above 5%"), "uniform T must not emit mesh warning");
        assert!(!uniform_html.contains("Heat balance error</th>"), "uniform T must not print a spurious % balance row");
        assert!(uniform_html.contains("id=\"boundary-heat-flows\""));

        // 2. 1 W gradient control (35 °C -> 15 °C, heat_flow_negligible = false):
        //    shows net boundary flows + 0.0% balance.
        let mut grad_done = completed();
        grad_done.summary.thermal = Some(WireThermalSummary {
            min_temperature_c: 15.0,
            max_temperature_c: 35.0,
            max_heat_flux_w_m2: 1e4,
            total_heat_in_w: 1.0,
            total_heat_out_w: 1.0,
            heat_balance_error_rel: 1.13e-13,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(1.13e-13),
            heat_flow_negligible: false,
            boundary_heat_flows: vec![
                WireBoundaryHeatFlow { name: "End-".into(), net_heat_w: 1.0 },
                WireBoundaryHeatFlow { name: "End+".into(), net_heat_w: -1.0 },
            ],
        });
        let grad_html = render_html_report(&input(&st, &grad_done, None, &info));
        for needle in [
            "banner ok\" id=\"thermal-summary\"",
            "Heat in and heat out balance",
            "Heat balance error</th><td>0.0%",
            "Heat balance residual (absolute)</th><td>1.1300e-13 W",
            "id=\"boundary-heat-flows\"",
            "<tr><td>End-</td><td>1 W</td><td>Into solid (+)</td></tr>",
            "<tr><td>End+</td><td>-1 W</td><td>Out of solid (−)</td></tr>",
        ] {
            assert!(grad_html.contains(needle), "1 W control thermal report lacks `{needle}`");
        }
    }

    #[test]
    fn h1_singularity_withholds_fatigue_verdicts_while_converged_smooth_bar_keeps_them() {
        use fx_fea_types::{WireFatigueBodySummary, WireFatigueConfig, WireFatigueSummary, WireMeanStressCorrection};
        let info = info();
        let mut st = study();
        st.fatigue = Some(WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: 500e6,
            endurance_pa: 200e6,
            endurance_cycles: 1e6,
            design_cycles: 1e6,
            mean_stress: WireMeanStressCorrection::Goodman,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
            constant: None,
            surface: None,
        });
        let mut done = completed();
        done.summary.fatigue = Some(WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: WireMeanStressCorrection::Goodman,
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
        });

        // 1. Singular L-bracket: must withhold positive fatigue verdict and all fatigue margins,
        //    while keeping Fine-mesh peak stresses as diagnostics.
        let singular = report(ConvergenceVerdict::ProbablySingular, true);
        let singular_html = render_html_report(&input(&st, &done, Some(&singular), &info));
        for needle in [
            "banner withheld\" id=\"fatigue-summary\"",
            "Fatigue verdict WITHHELD — probable stress singularity",
            "<th>Min Life Cycles</th><td>WITHHELD — probable stress singularity</td>",
            "<th>Max Damage D</th><td>WITHHELD — probable stress singularity</td>",
            "<th>Safety factor (at 1.0000e6 cycles)</th><td>WITHHELD — probable stress singularity</td>",
            "<th>Infinite-life endurance SF</th><td>WITHHELD — probable stress singularity</td>",
            "id=\"fatigue-withheld-note\"",
            "Peak von Mises (nodal averaged)</th><td>120 MPa",
            "Peak von Mises (unaveraged, element)</th><td>150 MPa",
        ] {
            assert!(singular_html.contains(needle), "singular fatigue report lacks `{needle}`");
        }
        for forbidden in ["banner ok\" id=\"fatigue-summary\"", "Infinite (≥10⁹)", "The part reaches the design life", "2.4728"] {
            assert!(!singular_html.contains(forbidden), "singular fatigue report leaked `{forbidden}`");
        }

        // 2. Multi-body singular bracket: per-body fatigue verdicts are withheld too while keeping
        //    peak stress and stress amplitude as unverified diagnostics.
        let mut mb_done = done.clone();
        if let Some(f) = mb_done.summary.fatigue.as_mut() {
            f.body_results = vec![
                WireFatigueBodySummary {
                    body_name: "LBracket".into(),
                    max_von_mises_pa: 80.88e6,
                    max_stress_amplitude_pa: 80.88e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 2.4728,
                    endurance_safety_factor: Some(2.4728),
                    yield_pa: Some(250e6),
                    uts_pa: Some(500e6),
                },
                WireFatigueBodySummary {
                    body_name: "TipBlock".into(),
                    max_von_mises_pa: 39.0e6,
                    max_stress_amplitude_pa: 39.0e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 5.12,
                    endurance_safety_factor: Some(5.12),
                    yield_pa: Some(150e6),
                    uts_pa: Some(500e6),
                },
            ];
        }
        let mb_singular_html = render_html_report(&input(&st, &mb_done, Some(&singular), &info));
        for needle in [
            "id=\"fatigue-body-table\"",
            "<th>Body Yield / Shared UTS</th>",
            "<td>LBracket</td><td>80.88 MPa</td><td>80.88 MPa</td><td>250 MPa / 500 MPa</td>\
             <td>WITHHELD (probable singularity)</td><td>WITHHELD (probable singularity)</td>\
             <td>WITHHELD (probable singularity)</td><td>WITHHELD (probable singularity)</td>",
            "id=\"fatigue-body-withheld-note\"",
        ] {
            assert!(mb_singular_html.contains(needle), "multi-body singular fatigue report lacks `{needle}`");
        }
        for forbidden in ["<td>2.4728</td>", "<td>5.12</td>", "Infinite (≥10⁹)"] {
            assert!(!mb_singular_html.contains(forbidden), "multi-body singular fatigue report leaked `{forbidden}`");
        }

        // Withholding for unresolved refinement or missing strength must never imply a singularity.
        let refining = report(ConvergenceVerdict::Refining, true);
        let unresolved = render_html_report(&input(&st, &mb_done, Some(&refining), &info));
        mb_done.summary.min_safety_factor = None;
        let missing = render_html_report(&input(&st, &mb_done, None, &info));
        assert!(unresolved.contains("Fatigue verdict WITHHELD — unresolved"));
        assert!(missing.contains("Fatigue verdict WITHHELD — unavailable"));
        for html in [unresolved, missing] {
            for forbidden in ["singular", "2.4728", "<td>5.12</td>", "Infinite (≥10⁹)", "The part reaches the design life"] {
                assert!(!html.contains(forbidden), "withheld report leaked {forbidden}");
            }
        }

        // 3. Converged smooth bar control: keeps positive infinite-life verdict and margins.
        let converged = report(ConvergenceVerdict::Converged, false);
        let converged_html = render_html_report(&input(&st, &done, Some(&converged), &info));
        for needle in [
            "banner ok\" id=\"fatigue-summary\"",
            "Shortest life Infinite (≥10⁹)",
            "The part reaches the design life of 1.0000e6 cycles.",
            "<th>Min Life Cycles</th><td>Infinite (≥10⁹)</td>",
            "<th>Safety factor (at 1.0000e6 cycles)</th><td>2.4728</td>",
            "<th>Infinite-life endurance SF</th><td>2.4728</td>",
        ] {
            assert!(converged_html.contains(needle), "converged fatigue control lacks `{needle}`");
        }
        assert!(!converged_html.contains("Fatigue verdict WITHHELD"));

        // Constant +230 MPa and alternating −30 MPa give 200 MPa here but 260 MPa at the other end.
        let mut reversed = done.clone();
        reversed.summary.max_von_mises_pa = 200e6;
        for (exceeds_yield, reaches_ultimate, message) in
            [(true, false, "static yield exceeded"), (true, true, "Ultimate strength reached"), (false, false, "Resolve the warnings")]
        {
            reversed.summary.fatigue.as_mut().unwrap().cycle =
                Some(fx_fea_types::WireFatigueCycle { max_von_mises_pa: 260e6, exceeds_yield, reaches_ultimate, requires_review: true });
            let html = render_html_report(&input(&st, &reversed, Some(&converged), &info));
            assert!(html.contains(message) && html.contains("260 MPa"), "missing {message} or cycle peak");
            assert!(!html.contains("The part reaches the design life") && !html.contains("banner ok\" id=\"fatigue-summary\""));
        }

        // 4. The same bar in a metal without an endurance limit: no life is called infinite, and a design
        //    life past the cycles of its strength is not shown to be reached.
        let mut aluminium = done.clone();
        if let Some(f) = aluminium.summary.fatigue.as_mut() {
            (f.min_life_cycles, f.infinite_life, f.life_beyond_cycles) = (5e8, false, Some(5e8));
        }
        let html = render_html_report(&input(&st, &aluminium, Some(&converged), &info));
        for needle in [
            "banner ok\" id=\"fatigue-summary\"",
            "Shortest life Longer than 5.0000e8 cycles",
            "The part reaches the design life of 1.0000e6 cycles.",
            "<th>Safety factor against S_e (at 5.0000e8 cycles)</th><td>2.4728</td>",
        ] {
            assert!(html.contains(needle), "report without an endurance limit lacks `{needle}`");
        }
        assert!(!html.contains("Infinite"), "nothing is infinite");
        assert!(!html.contains("plain metal"));
        // Where it may be welded, the verdict itself says what it leaves out.
        aluminium.summary.notes.push(WELD_NOTE.to_owned());
        let html = render_html_report(&input(&st, &aluminium, Some(&converged), &info));
        assert!(html.contains("The part reaches the design life of 1.0000e6 cycles. This is for the plain metal: welds usually fail far sooner."));
        if let Some(f) = aluminium.summary.fatigue.as_mut() {
            f.design_cycles = 1e9;
        }
        let html = render_html_report(&input(&st, &aluminium, Some(&converged), &info));
        assert!(
            html.contains("banner warn\" id=\"fatigue-summary\"") && html.contains("the design life of 1.0000e9 cycles is not shown to be reached")
        );
        assert!(!html.contains("The part reaches the design life"));
    }

    #[test]
    fn fatigue_at_endurance_limit_keeps_estimates_but_avoids_a_roundoff_verdict() {
        let info = info();
        let st = study();
        let mut done = completed();
        let converged = report(ConvergenceVerdict::Converged, false);
        let singular = report(ConvergenceVerdict::ProbablySingular, true);
        // A uniform nominal 45 ksi amplitude at a 45 ksi knee landed just
        // above it after solving. Check both sides even on a converged mesh.
        for (endurance, damage, infinite) in [(1.0 - 2.48e-13, 1.00000000000269, false), (1.0, 0.0, true), (1.0 + 2.48e-13, 0.0, true)] {
            done.summary.fatigue = Some(WireFatigueSummary {
                cycle: None,
                load_ratio: -1.0,
                mean_stress: WireMeanStressCorrection::Goodman,
                min_life_cycles: if infinite { 1e9 } else { 1e7 / damage },
                max_damage: damage,
                min_fatigue_sf: endurance,
                design_cycles: 1e7,
                infinite_life: infinite,
                life_beyond_cycles: None,
                endurance_safety_factor: Some(endurance),
                body_results: Vec::new(),
                governing: None,
                median_life_cycles: None,
                notch_estimate: None,
            });
            let html = render_html_report(&input(&st, &done, Some(&converged), &info));
            assert!(html.contains("Fatigue at the endurance limit") && html.contains("numerically indistinguishable from 1"));
            let life = if infinite { "Infinite (≥10⁹)" } else { "1.0000e7 cycles" };
            assert!(html.contains(&format!("<th>Min Life Cycles</th><td>{life}</td>")));
            assert!(!html.contains("expected to fail before") && !html.contains("The part reaches the design life"));
            let withheld = render_html_report(&input(&st, &done, Some(&singular), &info));
            assert!(withheld.contains("Fatigue verdict WITHHELD"));
            assert!(!withheld.contains("Fatigue at the endurance limit") && !withheld.contains("damage already exceeds 1"));
        }

        // The design can extend beyond the knee. Keep a substantial damage warning.
        let f = done.summary.fatigue.as_mut().unwrap();
        f.infinite_life = false;
        f.min_fatigue_sf = 1.0 - 2.48e-13;
        f.endurance_safety_factor = Some(f.min_fatigue_sf);
        f.min_life_cycles = 1e7;
        f.design_cycles = 2e7;
        f.max_damage = 2.0;
        let html = render_html_report(&input(&st, &done, None, &info));
        assert!(html.contains("Calculated damage exceeds 1") && html.contains("<th>Max Damage D</th><td>2</td>"));
    }

    #[test]
    fn fatigue_report_flags_static_yield_shared_sn_mismatch_and_low_cycle_cutoff() {
        use fx_fea_types::{WireFatigueBodySummary, WireFatigueConfig, WireFatigueSummary, WireMeanStressCorrection};
        let info = info();
        let mut st = study();
        st.fatigue = Some(WireFatigueConfig {
            load_ratio: 0.0,
            ultimate_pa: 500e6,
            endurance_pa: 200e6,
            endurance_cycles: 1e6,
            design_cycles: 1e6,
            mean_stress: WireMeanStressCorrection::Soderberg,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
            constant: None,
            surface: None,
        });

        // 1. Multi-body yielded polymer under steel S–N curve (07_mb_fat_yielded_polymer):
        //    must never show a green passing fatigue banner when SoftSpacer already yielded.
        let mut done = completed();
        done.summary.max_von_mises_pa = 150e6;
        done.summary.min_safety_factor = Some(0.75);
        done.summary.fatigue = Some(WireFatigueSummary {
            cycle: None,
            load_ratio: 0.0,
            mean_stress: WireMeanStressCorrection::Soderberg,
            min_life_cycles: 1e9,
            max_damage: 0.0,
            min_fatigue_sf: 1.3043,
            design_cycles: 1e6,
            infinite_life: true,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(1.3043),
            body_results: vec![
                WireFatigueBodySummary {
                    body_name: "SteelBar".into(),
                    max_von_mises_pa: 150e6,
                    max_stress_amplitude_pa: 75e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 1.4815,
                    endurance_safety_factor: Some(1.4815),
                    yield_pa: Some(250e6),
                    uts_pa: Some(500e6),
                },
                WireFatigueBodySummary {
                    body_name: "SoftSpacer".into(),
                    max_von_mises_pa: 40e6,
                    max_stress_amplitude_pa: 20e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 1.3043,
                    endurance_safety_factor: Some(1.3043),
                    yield_pa: Some(30e6),
                    uts_pa: Some(500e6),
                },
            ],
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        });
        let yielded_html = render_html_report(&input(&st, &done, None, &info));
        assert!(!yielded_html.contains("banner ok\" id=\"fatigue-summary\""), "yielded assembly must not get green fatigue banner");
        for needle in [
            "banner warn\" id=\"fatigue-summary\"",
            "static yield exceeded",
            "SoftSpacer",
            "S–N strength curve (shared across all bodies)",
            "id=\"fatigue-curve-mismatch\"",
            "SoftSpacer (yield 30 MPa)",
            "id=\"fatigue-shared-curve-note\"",
            "<th>Body Yield / Shared UTS</th>",
            "id=\"fatigue-model-limits\"",
        ] {
            assert!(yielded_html.contains(needle), "yielded multi-body fatigue report lacks `{needle}`");
        }

        // 2. Stressed weaker body below static yield, still incompatible with shared endurance limit.
        if let Some(f) = done.summary.fatigue.as_mut() {
            f.body_results[1].max_von_mises_pa = 20e6;
            f.body_results[1].max_stress_amplitude_pa = 10e6;
        }
        done.summary.min_safety_factor = Some(1.5);
        let mismatch_html = render_html_report(&input(&st, &done, None, &info));
        assert!(mismatch_html.contains("banner warn\" id=\"fatigue-summary\""));
        assert!(mismatch_html.contains("shared S–N curve exceeds body yield strength"));
        assert!(mismatch_html.contains("id=\"fatigue-curve-mismatch\""));

        // 3. Unloaded weaker body (03_mb_soderberg_ctrl control): no false alarm.
        if let Some(f) = done.summary.fatigue.as_mut() {
            f.body_results[1].max_von_mises_pa = 0.0;
            f.body_results[1].max_stress_amplitude_pa = 0.0;
        }
        let ctrl_html = render_html_report(&input(&st, &done, None, &info));
        assert!(ctrl_html.contains("Diagnostic fatigue estimate"));
        assert!(!ctrl_html.contains("banner ok\" id=\"fatigue-summary\""));
        assert!(!ctrl_html.contains("id=\"fatigue-curve-mismatch\""));
        assert!(ctrl_html.contains("id=\"fatigue-shared-curve-note\""));

        // 4. Low-cycle design life / hard cutoff at 0.9 S_ut (07_fat_lowcycle_500).
        let mut lc_st = study();
        lc_st.material.yield_pa = Some(500e6);
        lc_st.fatigue = Some(WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: 500e6,
            endurance_pa: 200e6,
            endurance_cycles: 1e6,
            design_cycles: 500.0,
            mean_stress: WireMeanStressCorrection::Goodman,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
            constant: None,
            surface: None,
        });
        let mut lc_done = completed();
        lc_done.summary.max_von_mises_pa = 450e6;
        lc_done.summary.min_safety_factor = Some(500.0 / 450.0);
        lc_done.summary.fatigue = Some(WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: WireMeanStressCorrection::Goodman,
            min_life_cycles: 1.0,
            max_damage: 500.0,
            min_fatigue_sf: 1.0,
            design_cycles: 500.0,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.4444),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        });
        let lc_html = render_html_report(&input(&lc_st, &lc_done, None, &info));
        assert!(lc_html.contains("id=\"fatigue-low-cycle-note\""));
        assert!(lc_html.contains("0.9 S_ut"));
        assert!(lc_html.contains("id=\"fatigue-model-limits\""));
    }

    #[test]
    fn h2_multibody_vibration_body_tables_show_only_computed_fields() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireBodySummary};
        let info = info();
        let alu =
            WireMaterial { name: "Al".into(), young_pa: 70e9, poisson: 0.33, density_kg_m3: Some(2700.0), yield_pa: Some(100e6), ..study().material };
        let bodies = vec![
            FeaStudyBody {
                key: FeaBodyKey { definition: "Beam1".into(), occurrence_path: Vec::new() },
                label: "Beam1".into(),
                use_cad_material: false,
                material: Some(study().material),
                mesh: None,
                shell: None,
            },
            FeaStudyBody {
                key: FeaBodyKey { definition: "Beam2".into(), occurrence_path: Vec::new() },
                label: "Beam2".into(),
                use_cad_material: false,
                material: Some(alu.clone()),
                mesh: None,
                shell: None,
            },
        ];
        let mats = vec![("Beam1".to_owned(), study().material, false), ("Beam2".to_owned(), alu, false)];

        // 1. Multi-body Harmonic (05_mb_harmonic): worker computes displacement amplitude only,
        //    so body table must show Max Disp Amplitude and omit phantom 0 MPa stress & Min SF.
        let mut h_st = study();
        h_st.bodies = bodies.clone();
        h_st.analysis = WireAnalysisType::Harmonic { start_hz: 150.0, stop_hz: 450.0, points: 21, damping_ratio: 0.05, log_spacing: false };
        let mut h_done = completed();
        h_done.bodies = vec!["Beam1".into(), "Beam2".into()];
        h_done.summary.max_von_mises_pa = 0.0;
        h_done.summary.min_safety_factor = None;
        h_done.summary.harmonic = Some(harmonic_summary());
        h_done.summary.modal = modal_completed().summary.modal;
        h_done.summary.body_summaries = vec![
            WireBodySummary {
                id: "Beam1".into(),
                node_count: 1024,
                element_count: 449,
                max_displacement_m: 6.8e-6,
                max_von_mises_pa: 0.0,
                min_safety_factor: None,
                min_temperature_c: None,
                max_temperature_c: None,
            },
            WireBodySummary {
                id: "Beam2".into(),
                node_count: 784,
                element_count: 339,
                max_displacement_m: 1.742e-4,
                max_von_mises_pa: 0.0,
                min_safety_factor: None,
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        let h_html = render_html_report(&HtmlReportInput { body_materials: &mats, ..input(&h_st, &h_done, None, &info) });
        for needle in [
            "id=\"body-table\"",
            "<th>Body</th><th>Material</th><th>Nodes</th><th>Elements</th><th>Max Disp Amplitude</th></tr>",
            "<tr><td>Beam1</td><td>Steel</td><td>1024</td><td>449</td><td>0.0068 mm</td></tr>",
            "<tr><td>Beam2</td><td>Al</td><td>784</td><td>339</td><td>0.1742 mm</td></tr>",
            "id=\"body-harmonic-note\"",
        ] {
            assert!(h_html.contains(needle), "harmonic multi-body report lacks `{needle}`");
        }
        for forbidden in ["<th>Peak Stress</th>", "<th>Min SF</th>", "<td>0 MPa</td>"] {
            assert!(!h_html.contains(forbidden), "harmonic multi-body report leaked `{forbidden}`");
        }

        // 2. Multi-body Random Vibration / PSD (05_mb_psd) WITH auxiliary modal basis attached:
        //    must NOT hide available 3σ stresses/displacements/SF, and must label the 3σ basis.
        let mut p_st = study();
        p_st.bodies = bodies;
        p_st.analysis = WireAnalysisType::RandomVibration {
            direction: [0.0, 1.0, 0.0],
            damping_ratio: 0.02,
            psd_table: vec![[20.0, 0.01], [2000.0, 0.01]],
            log_log: true,
            max_modes: 10,
        };
        let mut p_done = completed();
        p_done.bodies = vec!["Beam1".into(), "Beam2".into()];
        p_done.summary.max_von_mises_pa = 22.7366e6;
        p_done.summary.min_safety_factor = Some(10.9955);
        p_done.summary.modal = modal_completed().summary.modal;
        p_done.summary.psd = Some(WirePsdSummary {
            direction: [0.0, 1.0, 0.0],
            modes_used: 10,
            input_rms_g: 4.4497,
            max_disp_1sigma_m: 8.34e-5,
            max_disp_3sigma_m: 2.501e-4,
            max_von_mises_1sigma_pa: 7.5789e6,
            max_von_mises_3sigma_pa: 22.7366e6,
            modal_frequencies_hz: vec![204.3, 366.9],
            modal_rms: vec![1e-4, 2e-5],
        });
        p_done.summary.body_summaries = vec![
            WireBodySummary {
                id: "Beam1".into(),
                node_count: 1024,
                element_count: 449,
                max_displacement_m: 2.501e-4,
                max_von_mises_pa: 22.7366e6,
                min_safety_factor: Some(10.9955),
                min_temperature_c: None,
                max_temperature_c: None,
            },
            WireBodySummary {
                id: "Beam2".into(),
                node_count: 784,
                element_count: 339,
                max_displacement_m: 1.039e-4,
                max_von_mises_pa: 5.6378e6,
                min_safety_factor: Some(17.7374),
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        let p_html = render_html_report(&HtmlReportInput { body_materials: &mats, ..input(&p_st, &p_done, None, &info) });
        for needle in [
            "id=\"body-table\"",
            "<th>Body</th><th>Material</th><th>Nodes</th><th>Elements</th><th>Peak Stress (3σ)</th><th>Max Disp (3σ)</th><th>Min SF (3σ)</th></tr>",
            "<tr><td>Beam1</td><td>Steel</td><td>1024</td><td>449</td><td>22.7366 MPa</td><td>0.2501 mm</td><td>10.9955</td></tr>",
            "<tr><td>Beam2</td><td>Al</td><td>784</td><td>339</td><td>5.6378 MPa</td><td>0.1039 mm</td><td>17.7374</td></tr>",
            "id=\"body-psd-note\"",
        ] {
            assert!(p_html.contains(needle), "PSD multi-body report lacks `{needle}`");
        }
    }
}
