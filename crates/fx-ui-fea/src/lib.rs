//! SolidCraft FEA Simulation UI crate (Layer 5).
//!
//! Holds the floating Simulation card, shared face-picking bridge, non-blocking off-thread
//! `FeaSolveJob` & `FeaCheckJob` polling, strict result identity invalidation, the banded 3D
//! result contour overlay, support/load glyphs, and `MAX` / `MIN` pins with a click probe, plus the
//! trust tools: the 3-level mesh study (`FeaConvergeJob`), the withheld safety factor for a probable
//! singularity, and `.vtu` / HTML report exports of the results on screen.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod glyphs;
pub mod overlay;
pub mod panel;
pub mod pins;

use std::path::PathBuf;

use fx_engine_fea::worker::{CheckOutcome, CompletedSolve, ConvergeRequest, FeaCheckJob, FeaConvergeJob, FeaSolveJob};
use fx_fea_types::{ConvergenceReport, FeaStudy, WireConstraint, WireError, WireLoad, WireLocalMeshSize, WireProgress};
use serde_json::Value;
use solidcraft_engine::{Sel, Session};
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

use crate::glyphs::{GlyphKey, Hovered, SetupGlyphs, build_from_world, draw_setup_glyphs};
use crate::overlay::{ContourStyle, DrawOptions, OverlayMesh, ResultQuantity, build_overlay, draw_overlay, overlay_analysis_mode};
use crate::pins::{ProbeHit, ProjectFn, paint_extreme_pins, paint_probe, probe_at_screen_pos, probe_vertex};

/// A SolidCraft face picked via the shared selection model, resolved to its persistent `FaceName`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFace {
    pub body: String,
    pub face_name: String,
    pub inferred: bool,
}

/// Truthful lifecycle state of the currently displayed FEA results.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ResultStatus {
    #[default]
    Empty,
    UpToDate,
    Checking,
    Stale {
        reason: String,
    },
    BrokenBc {
        missing_faces: Vec<String>,
    },
    Failed {
        message: String,
        wire_error: Option<WireError>,
    },
}

/// A copy of one setup item being edited in place in the panel; Save sends it back with
/// `sim.study.update`, Cancel drops it.
#[derive(Debug, Clone, PartialEq)]
pub enum SetupEditItem {
    Constraint(WireConstraint),
    Load(WireLoad),
    LocalSize(WireLocalMeshSize),
}

/// The item being edited: its study, its index in that study's list, and the working copy.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupEdit {
    pub study_id: String,
    pub index: usize,
    pub item: SetupEditItem,
}

/// Persistent UI state kept between frames inside `SolveApp::plugins.fea`.
pub struct State {
    pub open: bool,
    pub selected_study_id: Option<String>,
    pub draft_study_name: String,
    pub draft_body: String,
    pub draft_material_idx: usize,
    /// Kind chosen in the "Add support" builder (index into the panel's support kinds).
    pub draft_bc_kind: usize,
    /// Parameters of the support the builder adds next (names and faces are set on Add).
    pub draft_bc: WireConstraint,
    /// Kind chosen in the "Add load" builder (index into the panel's load kinds).
    pub draft_load_kind: usize,
    /// Parameters of the load the builder adds next.
    pub draft_load: WireLoad,
    /// Target size (mm) of the next local mesh refinement.
    pub draft_local_size_mm: f64,
    /// The setup item being edited in place, if any.
    pub editing: Option<SetupEdit>,
    /// Focus the new-study name field on the next frame (the ribbon's New Study).
    pub focus_new_study: bool,
    pub show_overlay: bool,
    pub quantity: ResultQuantity,
    pub deform_scale: f32,
    /// Banded isovalue contours (default) or smooth shader shading.
    pub style: ContourStyle,
    /// Fixed colormap range in display units; `None` is the field's own min..max.
    pub range_override: Option<(f32, f32)>,
    /// Draw the Tet10 element boundary edges over the contour.
    pub show_mesh_edges: bool,
    /// Draw the `MAX` / `MIN` callout pins.
    pub show_pins: bool,
    /// Draw support/load glyphs and bound-face highlights.
    pub show_glyphs: bool,
    /// A primary click in the viewport probes the nearest result node.
    pub probe_mode: bool,
    pub probe: Option<ProbeHit>,
    /// Yield strength of the active study's material (for the probe's local safety factor).
    pub yield_pa: Option<f64>,
    /// Panel rows under the pointer: their faces are highlighted brightly in 3D.
    pub hovered_bc_idx: Option<usize>,
    pub hovered_load_idx: Option<usize>,
    pub glyphs: Option<SetupGlyphs>,
    glyph_key: Option<GlyphKey>,
    /// The floating card's last screen rectangle (probe clicks there are the panel's).
    pub panel_rect: Option<egui::Rect>,
    pub last_result: Option<CompletedSolve>,
    pub cached_overlay: Option<OverlayMesh>,
    pub revision: u64,
    pub result_session_uid: Option<u64>,
    pub result_doc_revision: Option<u64>,
    pub result_study_id: Option<String>,
    pub last_seen_session_uid: Option<u64>,
    pub last_seen_doc_revision: Option<u64>,
    pub last_seen_study_id: Option<String>,
    pub status: ResultStatus,
    pub active_progress: Option<WireProgress>,
    /// The selected study's last 3-level mesh study (cleared with the results' identity).
    pub last_convergence: Option<ConvergenceReport>,
    /// Why the last mesh study failed (the results on screen stay).
    pub last_converge_error: Option<String>,
    /// Where the last export was saved, or why it failed.
    pub last_export_notice: Option<String>,
    /// `last_export_notice` reports a failure.
    pub export_notice_is_error: bool,
    job: Option<FeaSolveJob>,
    check_job: Option<FeaCheckJob>,
    converge_job: Option<FeaConvergeJob>,
}

/// What the panel's headline safety factor shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeadlineSafetyFactor {
    /// No yield strength, or no results.
    None,
    Value(f64),
    /// The mesh study found a probable stress singularity: no safety factor is shown.
    Withheld,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            selected_study_id: None,
            draft_study_name: "Static Study".to_owned(),
            draft_body: String::new(),
            draft_material_idx: 0,
            draft_bc_kind: 0,
            draft_bc: panel::bc_template(0),
            draft_load_kind: 0,
            draft_load: panel::load_template(0),
            draft_local_size_mm: 1.0,
            editing: None,
            focus_new_study: false,
            show_overlay: true,
            quantity: ResultQuantity::VonMisesAvgMpa,
            deform_scale: 0.0,
            style: ContourStyle::Banded,
            range_override: None,
            show_mesh_edges: false,
            show_pins: true,
            show_glyphs: true,
            probe_mode: false,
            probe: None,
            yield_pa: None,
            hovered_bc_idx: None,
            hovered_load_idx: None,
            glyphs: None,
            glyph_key: None,
            panel_rect: None,
            last_result: None,
            cached_overlay: None,
            revision: 0,
            result_session_uid: None,
            result_doc_revision: None,
            result_study_id: None,
            last_seen_session_uid: None,
            last_seen_doc_revision: None,
            last_seen_study_id: None,
            status: ResultStatus::Empty,
            active_progress: None,
            last_convergence: None,
            last_converge_error: None,
            last_export_notice: None,
            export_notice_is_error: false,
            job: None,
            check_job: None,
            converge_job: None,
        }
    }
}

impl State {
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.job.is_some() || self.converge_job.is_some()
    }

    /// A 3-level mesh study is running.
    #[must_use]
    pub fn is_converging(&self) -> bool {
        self.converge_job.is_some()
    }

    /// The mesh study of the results on screen, if one was run.
    #[must_use]
    pub fn current_convergence(&self) -> Option<&ConvergenceReport> {
        let study = self.result_study_id.as_deref()?;
        self.last_convergence.as_ref().filter(|c| c.study_id == study && self.selected_study_id.as_deref() == Some(study))
    }

    /// Forget the mesh study and the export notice (their results changed).
    fn clear_trust(&mut self) {
        let had = self.last_convergence.take().is_some() | self.last_converge_error.take().is_some() | self.last_export_notice.take().is_some();
        self.export_notice_is_error = false;
        if had {
            self.bump_revision();
        }
    }

    /// Cancel a running mesh study, returning `true` if one was running.
    fn cancel_converge(&mut self) -> bool {
        match self.converge_job.take() {
            Some(job) => {
                job.cancel();
                self.active_progress = None;
                true
            }
            None => false,
        }
    }

    /// Launch the non-blocking 3-level mesh study on `study`, tracking `request`'s target.
    pub fn start_converge(&mut self, session: &Session, study: FeaStudy, request: ConvergeRequest) {
        self.cancel_job();
        self.check_job = None;
        self.last_converge_error = None;
        self.selected_study_id = Some(study.id.clone());
        self.last_seen_session_uid = Some(session.uid);
        self.last_seen_doc_revision = Some(session.doc_revision());
        self.last_seen_study_id = self.selected_study_id.clone();
        self.converge_job = Some(FeaConvergeJob::start(
            session.doc.to_json(),
            study,
            session.doc_revision(),
            session.uid,
            fx_engine_fea::default_exchange_tolerance(),
            request,
        ));
        self.bump_revision();
    }

    /// The probe's position (m) on the results on screen, for the mesh study to track.
    #[must_use]
    pub fn probe_point_m(&self) -> Option<[f64; 3]> {
        if !self.is_overlay_valid() {
            return None;
        }
        let hit = self.probe.as_ref()?;
        let field = self.last_result.as_ref()?.surface_field.as_ref()?;
        field.positions_m.get(usize::try_from(hit.vertex).ok()?).map(|p| p.map(f64::from))
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    /// Strict result-identity invariant: the 3D contour overlay may only be drawn (and hide the
    /// live CAD body) when results are `UpToDate` and belong to the active session, document
    /// revision, and selected study.
    #[must_use]
    pub fn is_overlay_valid(&self) -> bool {
        self.show_overlay
            && self.status == ResultStatus::UpToDate
            && self.cached_overlay.is_some()
            && self.result_session_uid.is_some()
            && self.result_session_uid == self.last_seen_session_uid
            && self.result_doc_revision.is_some()
            && self.result_doc_revision == self.last_seen_doc_revision
            && self.result_study_id.is_some()
            && self.result_study_id == self.selected_study_id
    }

    /// Launch a non-blocking background solve on `study`.
    pub fn start_job(&mut self, session: &Session, study: FeaStudy) {
        self.cancel_job();
        self.check_job = None;
        self.active_progress = None;
        self.selected_study_id = Some(study.id.clone());
        self.last_seen_session_uid = Some(session.uid);
        self.last_seen_doc_revision = Some(session.doc_revision());
        self.last_seen_study_id = self.selected_study_id.clone();
        let doc_json = session.doc.to_json();
        self.job =
            Some(FeaSolveJob::start_for_revision(
                doc_json,
                study,
                session.doc_revision(),
                session.uid,
                fx_engine_fea::default_exchange_tolerance(),
                None,
                None,
                false,
            ));
    }

    /// Cancel an active solve job, returning `true` if one was running.
    pub fn cancel_job(&mut self) -> bool {
        self.active_progress = None;
        let converging = self.cancel_converge();
        if let Some(job) = self.job.take() {
            job.cancel();
            true
        } else {
            converging
        }
    }

    /// Clear all cached results and identity stamps (used on session switch).
    fn clear_results(&mut self) {
        self.last_result = None;
        self.cached_overlay = None;
        self.probe = None;
        self.result_session_uid = None;
        self.result_doc_revision = None;
        self.result_study_id = None;
        self.status = ResultStatus::Empty;
        self.clear_trust();
        self.bump_revision();
    }

    /// Spawn a background `FeaCheckJob` for `study` at `(session.uid, session.doc_revision())`.
    fn start_check_job(&mut self, session: &Session, study: FeaStudy) {
        let doc_json = session.doc.to_json();
        self.check_job =
            Some(FeaCheckJob::start(doc_json, study, session.doc_revision(), session.uid, fx_engine_fea::default_exchange_tolerance(), None, None));
        if !self.is_running() {
            self.status = ResultStatus::Checking;
        }
        self.bump_revision();
    }

    /// Rebuild the GPU overlay mesh from `last_result` with the current quantity and deformation
    /// scale; a standing probe is re-read at its node.
    pub fn rebuild_overlay(&mut self) {
        let Some(res) = &self.last_result else {
            self.cached_overlay = None;
            self.probe = None;
            self.bump_revision();
            return;
        };
        let Some(sf) = &res.surface_field else {
            self.cached_overlay = None;
            self.probe = None;
            self.bump_revision();
            return;
        };
        let prev_normals = self.cached_overlay.as_ref().map(|o| o.normals.as_slice());
        self.cached_overlay = Some(build_overlay(res.body.clone(), sf, self.quantity, self.deform_scale, prev_normals));
        let prev = self.probe.take();
        self.probe = prev.and_then(|p| probe_vertex(self, p.vertex, p.corner));
        self.bump_revision();
    }

    /// Whether glyphs are wanted now: the panel is open, or results are on screen.
    fn glyphs_wanted(&self) -> bool {
        self.show_glyphs && (self.open || self.is_overlay_valid())
    }

    /// Whether the host must supply a viewport projection to [`show`] this frame.
    #[must_use]
    pub fn wants_projection(&self) -> bool {
        self.is_overlay_valid() && (self.show_pins || self.probe_mode || self.probe.is_some())
    }

    /// Rebuild the support/load glyphs when the session, revision, study or hovered row changed.
    fn refresh_glyphs(&mut self, session: &Session) {
        let wanted = self.glyphs_wanted();
        let Some(study_id) = self.selected_study_id.clone().filter(|_| wanted) else {
            if self.glyphs.take().is_some() || self.glyph_key.is_some() {
                self.glyph_key = None;
                self.bump_revision();
            }
            return;
        };
        let key = GlyphKey {
            session_uid: session.uid,
            doc_revision: session.doc_revision(),
            study_id,
            hovered: Hovered { bc: self.hovered_bc_idx, load: self.hovered_load_idx },
        };
        if self.glyph_key.as_ref() == Some(&key) {
            return;
        }
        let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == key.study_id);
        self.glyphs = match (study, session.world_state()) {
            (Some(study), Ok(world)) => build_from_world(&world, &study, key.hovered),
            _ => None,
        };
        self.glyph_key = Some(key);
        self.bump_revision();
    }
}

/// Whether the floating Simulation panel is currently open.
#[must_use]
pub fn is_open(st: &State) -> bool {
    st.open
}

/// Toggle or set panel visibility (`sim.panel`).
pub fn set_open(st: &mut State, visible: Option<bool>) {
    let open = visible.unwrap_or(!st.open);
    if open != st.open {
        st.open = open;
        if !open {
            st.panel_rect = None;
            st.hovered_bc_idx = None;
            st.hovered_load_idx = None;
        }
        // Glyph visibility follows the panel.
        st.bump_revision();
    }
}

/// Adopt a `sim.solve` command reply into the live viewport overlay (for command palette / MCP / control channel).
pub fn load_command_result(st: &mut State, session: &Session, reply: &Value) {
    let Ok(summary) = serde_json::from_value::<fx_fea_types::WireResultSummary>(reply.get("summary").cloned().unwrap_or(Value::Null)) else {
        return;
    };
    let Ok(staleness) = serde_json::from_value::<fx_fea_types::StalenessKeys>(reply.get("staleness").cloned().unwrap_or(Value::Null)) else {
        return;
    };
    let Some(study_id) = reply.get("study_id").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    let Some(body) = reply.get("body").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    let cached = reply.get("cached").and_then(Value::as_bool).unwrap_or(false);
    let inferred_face_warnings = reply
        .get("inferred_face_warnings")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let surface_field = fx_engine_fea::worker::load_cached_surface_field(&staleness.solve_hash, None);
    let auto_scale = surface_field.as_ref().map_or(0.0, crate::overlay::auto_deform_scale);

    st.cancel_job();
    st.check_job = None;
    if st.last_convergence.as_ref().is_some_and(|c| c.study_id != study_id) || st.result_doc_revision != Some(session.doc_revision()) {
        st.clear_trust();
    }
    st.selected_study_id = Some(study_id.clone());
    st.result_session_uid = Some(session.uid);
    st.result_doc_revision = Some(session.doc_revision());
    st.result_study_id = Some(study_id.clone());
    st.last_seen_session_uid = Some(session.uid);
    st.last_seen_doc_revision = Some(session.doc_revision());
    st.last_seen_study_id = Some(study_id.clone());
    st.status = ResultStatus::UpToDate;
    st.last_result = Some(CompletedSolve { study_id, body, cached, staleness, inferred_face_warnings, summary, surface_field });
    st.deform_scale = auto_scale;
    st.show_overlay = true;
    st.open = true;
    st.rebuild_overlay();
}

/// Adopt a `sim.converge` command reply: its Fine level's results and its report.
pub fn load_converge_result(st: &mut State, session: &Session, reply: &Value) {
    let Ok(report) = serde_json::from_value::<ConvergenceReport>(reply.get("report").cloned().unwrap_or(Value::Null)) else {
        return;
    };
    let mut solve = reply.clone();
    if let Some(obj) = solve.as_object_mut() {
        obj.insert("summary".to_owned(), reply.get("fine_summary").cloned().unwrap_or(Value::Null));
        obj.insert("cached".to_owned(), Value::Bool(true));
    }
    load_command_result(st, session, &solve);
    if st.result_study_id.as_deref() == Some(report.study_id.as_str()) && st.result_doc_revision == Some(session.doc_revision()) {
        st.last_converge_error = None;
        st.last_convergence = Some(report);
        st.bump_revision();
    }
}

/// The panel's headline safety factor: withheld when the mesh study found a probable singularity,
/// the converged study's when it ran, else the single solve's.
#[must_use]
pub fn headline_safety_factor(st: &State) -> HeadlineSafetyFactor {
    if let Some(conv) = st.current_convergence() {
        if conv.safety_factor_withheld {
            return HeadlineSafetyFactor::Withheld;
        }
        if let Some(sf) = conv.safety_factor.filter(|v| v.is_finite()) {
            return HeadlineSafetyFactor::Value(sf);
        }
    }
    match st.last_result.as_ref().and_then(|r| r.summary.min_safety_factor).filter(|v| v.is_finite()) {
        Some(sf) => HeadlineSafetyFactor::Value(sf),
        None => HeadlineSafetyFactor::None,
    }
}

/// The ribbon's and panel's Mesh Study: run the selected study on Coarse, Medium and Fine meshes
/// in the background, tracking the probe when one is placed, else the global peak.
///
/// # Errors
/// Why nothing started: no study yet, or the study lacks a support or a load.
pub fn converge_selected(st: &mut State, session: &Session) -> Result<(), String> {
    set_open(st, Some(true));
    if st.is_converging() {
        return Ok(());
    }
    let study = find_selected_study(st, session).ok_or_else(|| "Create a simulation study first".to_owned())?;
    if study.constraints.is_empty() || study.loads.is_empty() {
        return Err(format!("Study `{}` needs at least one support and one load", study.name));
    }
    let request = ConvergeRequest { probe_point_m: st.probe_point_m(), ..ConvergeRequest::default() };
    st.start_converge(session, study, request);
    Ok(())
}

/// The results on screen, when they are current for the selected study.
fn current_result(st: &State) -> Result<&CompletedSolve, String> {
    let res = st.last_result.as_ref().ok_or_else(|| "Solve the study first".to_owned())?;
    if st.status != ResultStatus::UpToDate || st.selected_study_id.as_deref() != Some(res.study_id.as_str()) {
        return Err("The results are out of date: solve the study again first".to_owned());
    }
    Ok(res)
}

fn note_export(st: &mut State, outcome: &Result<PathBuf, String>) {
    st.export_notice_is_error = outcome.is_err();
    st.last_export_notice = Some(match outcome {
        Ok(path) => format!("Saved {}", path.display()),
        Err(why) => why.clone(),
    });
    st.bump_revision();
}

/// The ribbon's and panel's Export VTU: write the surface results on screen to
/// `<cache>/exports/<study>.vtu` (no new solve).
///
/// # Errors
/// No current results, or the file could not be written.
pub fn export_vtu_selected(st: &mut State) -> Result<PathBuf, String> {
    let outcome = (|| {
        let res = current_result(st)?;
        let field = res.surface_field.as_ref().ok_or_else(|| "These results carry no surface field to export".to_owned())?;
        let path = fx_engine_fea::export_vtu::default_export_path(None, &res.study_id, "vtu")?;
        fx_engine_fea::export_vtu::write_surface_vtu(field, &path)?;
        Ok(path)
    })();
    note_export(st, &outcome);
    outcome
}

/// The ribbon's and panel's HTML Report: write the results on screen (with their mesh study when
/// one ran) to `<cache>/exports/<study>.html` (no new solve).
///
/// # Errors
/// No current results or study, or the file could not be written.
pub fn export_report_selected(st: &mut State, session: &Session) -> Result<PathBuf, String> {
    let outcome = (|| {
        let res = current_result(st)?;
        let study = fx_engine_fea::load_studies(&session.doc)
            .studies
            .into_iter()
            .find(|s| s.id == res.study_id)
            .ok_or_else(|| "The study is no longer in the design".to_owned())?;
        let cad = study.use_cad_material.then(|| fx_engine_fea::cad_material::cad_material_for_body(session, &study.body)).flatten();
        let (material, material_from_cad) = fx_engine_fea::solved_material(&study, cad);
        let worker_info = fx_engine_fea::worker::probe_runtime(None).worker_info;
        let input = fx_engine_fea::report_html::HtmlReportInput {
            solidcraft_version: fx_engine_fea::SOLIDCRAFT_VERSION,
            worker_info: worker_info.as_ref(),
            study: &study,
            material: &material,
            material_from_cad,
            completed: res,
            convergence: st.current_convergence(),
            screenshot_png: None,
        };
        let path = fx_engine_fea::export_vtu::default_export_path(None, &study.id, "html")?;
        fx_engine_fea::report_html::write_html_report(&input, &path)?;
        Ok(path)
    })();
    note_export(st, &outcome);
    outcome
}

/// The ribbon's New Study: open the panel with its study name field focused.
pub fn request_new_study(st: &mut State) {
    set_open(st, Some(true));
    st.focus_new_study = true;
}

/// The ribbon's Run Study: open the panel and solve its selected study in the background.
///
/// # Errors
/// Why nothing started: no study yet, or the study lacks a support or a load.
pub fn solve_selected(st: &mut State, session: &Session) -> Result<(), String> {
    set_open(st, Some(true));
    if st.is_running() {
        return Ok(());
    }
    let study = find_selected_study(st, session).ok_or_else(|| "Create a simulation study first".to_owned())?;
    if study.constraints.is_empty() || study.loads.is_empty() {
        return Err(format!("Study `{}` needs at least one support and one load", study.name));
    }
    st.start_job(session, study);
    Ok(())
}

/// Cancel an active background FEA solve (Escape key hook).
pub fn cancel(st: &mut State) -> bool {
    st.cancel_job()
}

fn find_selected_study(st: &mut State, session: &Session) -> Option<FeaStudy> {
    let studies = fx_engine_fea::load_studies(&session.doc).studies;
    if st.selected_study_id.as_ref().is_none_or(|id| !studies.iter().any(|s| s.id == *id)) {
        st.selected_study_id = studies.first().map(|s| s.id.clone());
    }
    st.selected_study_id.as_deref().and_then(|id| studies.into_iter().find(|s| s.id == id))
}

/// Poll background FEA jobs and maintain strict result identity against `(session.uid, doc_revision, study_id)`
/// without blocking the window thread, then refresh the setup glyphs.
pub fn tick(st: &mut State, session: &Session, ctx: &egui::Context) {
    tick_jobs(st, session, ctx);
    st.refresh_glyphs(session);
}

fn tick_jobs(st: &mut State, session: &Session, ctx: &egui::Context) {
    let cur_uid = session.uid;
    let cur_rev = session.doc_revision();

    // 1. Session / document tab switch: drop everything immediately.
    if st.last_seen_session_uid != Some(cur_uid) {
        st.cancel_job();
        st.check_job = None;
        st.selected_study_id = None;
        st.clear_results();
        st.last_seen_session_uid = Some(cur_uid);
        st.last_seen_doc_revision = Some(cur_rev);
        let active_study = find_selected_study(st, session);
        st.last_seen_study_id = st.selected_study_id.clone();
        if st.open
            && let Some(study) = active_study
        {
            st.start_check_job(session, study);
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        return;
    }

    // 2. Document revision change (CAD edit, undo/redo, or study edit):
    //    Immediately invalidate UpToDate -> Checking so hides_body() returns false on this very frame.
    if st.last_seen_doc_revision != Some(cur_rev) {
        st.last_seen_doc_revision = Some(cur_rev);
        if st.job.as_ref().is_some_and(|j| j.doc_revision != cur_rev) {
            st.cancel_job();
        }
        if st.converge_job.as_ref().is_some_and(|j| j.doc_revision != cur_rev) {
            st.cancel_converge();
        }
        st.check_job = None;
        // A mesh study and an export describe the old revision's results.
        st.clear_trust();

        let had_result = st.last_result.is_some() || st.cached_overlay.is_some() || st.status == ResultStatus::UpToDate;
        let active_study = find_selected_study(st, session);
        st.last_seen_study_id = st.selected_study_id.clone();

        if let Some(study) = active_study {
            if st.open || had_result {
                st.start_check_job(session, study);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            } else if st.status == ResultStatus::UpToDate {
                st.status = ResultStatus::Stale { reason: "Model or study changed".into() };
                st.bump_revision();
            }
        } else {
            st.clear_results();
        }
    }

    // 3. Study selection switch inside the same document: verify/restore cache for the newly selected study.
    if st.last_seen_study_id != st.selected_study_id {
        st.last_seen_study_id = st.selected_study_id.clone();
        st.check_job = None;
        st.clear_trust();
        let active_study = find_selected_study(st, session);
        if st.result_study_id != st.selected_study_id {
            st.bump_revision();
            if let Some(study) = active_study {
                if !st.is_running() {
                    st.start_check_job(session, study);
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            } else {
                st.clear_results();
            }
        }
    }

    // 4. Poll background staleness / cache-hit / broken-BC check job.
    let check_done = st.check_job.as_mut().and_then(FeaCheckJob::try_poll);
    if st.check_job.is_some() && check_done.is_none() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    if let Some(outcome) = check_done
        && let Some(done_check) = st.check_job.take()
    {
        let matches_current = done_check.session_uid == cur_uid
            && done_check.doc_revision == cur_rev
            && st.selected_study_id.as_deref() == Some(done_check.study_id.as_str());
        if matches_current && !st.is_running() {
            match outcome {
                CheckOutcome::CacheHit(completed) => {
                    let completed = *completed;
                    let same_study = st.last_result.as_ref().is_some_and(|r| r.study_id == completed.study_id);
                    if !same_study {
                        st.deform_scale = completed.surface_field.as_ref().map_or(0.0, crate::overlay::auto_deform_scale);
                    }
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(completed);
                    st.status = ResultStatus::UpToDate;
                    st.rebuild_overlay();
                }
                CheckOutcome::BrokenBc { missing_faces } => {
                    st.cached_overlay = None;
                    st.status = ResultStatus::BrokenBc { missing_faces };
                    st.bump_revision();
                }
                CheckOutcome::BrokenBody => {
                    let body_name = fx_engine_fea::load_studies(&session.doc)
                        .studies
                        .into_iter()
                        .find(|s| s.id == done_check.study_id)
                        .map_or_else(|| "<unknown>".to_owned(), |s| s.body);
                    st.cached_overlay = None;
                    st.status = ResultStatus::BrokenBc { missing_faces: vec![format!("Body '{body_name}' missing")] };
                    st.bump_revision();
                }
                CheckOutcome::Stale { .. } => {
                    st.cached_overlay = None;
                    if st.last_result.as_ref().is_some_and(|r| r.study_id == done_check.study_id) {
                        st.status = ResultStatus::Stale { reason: "Model or study changed".into() };
                    } else {
                        st.last_result = None;
                        st.result_session_uid = None;
                        st.result_doc_revision = None;
                        st.result_study_id = None;
                        st.status = ResultStatus::Empty;
                    }
                    st.bump_revision();
                }
                CheckOutcome::Error(message) => {
                    st.cached_overlay = None;
                    st.status = ResultStatus::Failed { message, wire_error: None };
                    st.bump_revision();
                }
            }
            ctx.request_repaint();
        }
    }

    // 5. Poll active background solve job and stream live stage progress.
    if let Some(job) = st.job.as_mut() {
        st.active_progress = job.progress();
        match job.try_poll() {
            None => {
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            Some(Ok(completed)) => {
                let done_job = st.job.take();
                st.active_progress = None;
                let still_current = done_job.is_some_and(|j| j.session_uid == cur_uid && j.doc_revision == cur_rev);
                if still_current {
                    let same_study = st.last_result.as_ref().is_some_and(|r| r.study_id == completed.study_id);
                    if !same_study {
                        st.deform_scale = completed.surface_field.as_ref().map_or(0.0, crate::overlay::auto_deform_scale);
                    }
                    st.selected_study_id = Some(completed.study_id.clone());
                    st.last_seen_study_id = Some(completed.study_id.clone());
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(completed);
                    st.status = ResultStatus::UpToDate;
                    st.show_overlay = true;
                    st.rebuild_overlay();
                } else {
                    st.status = ResultStatus::Stale { reason: "Model changed during solve".into() };
                    st.bump_revision();
                }
                ctx.request_repaint();
            }
            Some(Err(fail)) => {
                st.job = None;
                st.active_progress = None;
                if !fail.is_cancelled() {
                    st.cached_overlay = None;
                    st.status = ResultStatus::Failed { message: fail.message, wire_error: fail.wire_error.map(|e| *e) };
                    st.bump_revision();
                }
                ctx.request_repaint();
            }
        }
    }

    // 6. Poll the 3-level mesh study: its Fine level becomes the results on screen.
    if let Some(job) = st.converge_job.as_mut() {
        st.active_progress = job.progress();
        match job.try_poll() {
            None => {
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            Some(Ok((report, completed))) => {
                let done_job = st.converge_job.take();
                st.active_progress = None;
                let still_current = done_job.is_some_and(|j| j.session_uid == cur_uid && j.doc_revision == cur_rev);
                if still_current {
                    if st.last_result.as_ref().is_none_or(|r| r.study_id != completed.study_id) {
                        st.deform_scale = completed.surface_field.as_ref().map_or(0.0, crate::overlay::auto_deform_scale);
                    }
                    st.selected_study_id = Some(completed.study_id.clone());
                    st.last_seen_study_id = Some(completed.study_id.clone());
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(completed);
                    st.last_convergence = Some(report);
                    st.last_converge_error = None;
                    st.status = ResultStatus::UpToDate;
                    st.show_overlay = true;
                    st.rebuild_overlay();
                } else {
                    st.status = ResultStatus::Stale { reason: "Model changed during the mesh study".into() };
                    st.bump_revision();
                }
                ctx.request_repaint();
            }
            Some(Err(fail)) => {
                st.converge_job = None;
                st.active_progress = None;
                if !fail.is_cancelled() {
                    // The results on screen stay valid: only the study failed.
                    st.last_converge_error = Some(fail.message);
                    st.bump_revision();
                }
                ctx.request_repaint();
            }
        }
    }
}

/// Resolve all currently selected faces in SolidCraft's shared selection model to persistent names
/// matching `solidcraft-exchange`'s `Face.name` and `Face.inferred`.
#[must_use]
pub fn picked_faces(session: &Session) -> Vec<PickedFace> {
    let Ok(world) = session.world_state() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for sel in &session.selection {
        if let Sel::Face { body, index, .. } = sel
            && let Some(mb) = world.body(body.as_str())
            && let Some(face_name) = solidcraft_engine::doc::naming::face_names(mb).get(*index).cloned()
        {
            let inferred = !solidcraft_engine::doc::naming::face_name_exact(mb, *index);
            if !out.iter().any(|p: &PickedFace| p.body == *body && p.face_name == face_name) {
                out.push(PickedFace { body: body.clone(), face_name, inferred });
            }
        }
    }
    out
}

/// Yield strength of the selected study's material.
fn active_yield_pa(st: &State, session: &Session) -> Option<f64> {
    let id = st.selected_study_id.as_deref()?;
    fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == id)?.material.yield_pa
}

/// Show the viewport pins/probe and the floating Simulation panel; return command actions to
/// run via `app.run`. `project` maps display millimetres to the screen through the host's one
/// camera; `pointer_covered` is whether another card or panel is in front of the pointer.
pub fn show(
    st: &mut State,
    session: &Session,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    project: &ProjectFn<'_>,
    pointer_covered: bool,
) -> Vec<(String, Value)> {
    if st.is_overlay_valid() {
        if st.probe_mode {
            let click = ui.input(|i| if i.pointer.primary_clicked() { i.pointer.interact_pos() } else { None });
            if let Some(at) = click
                && rect.contains(at)
                && !pointer_covered
                && !st.panel_rect.is_some_and(|r| r.contains(at))
            {
                st.yield_pa = active_yield_pa(st, session);
                if let Some(hit) = probe_at_screen_pos(st, at, project) {
                    st.probe = Some(hit);
                    ui.ctx().request_repaint();
                }
            }
        }
        if let Some(overlay) = &st.cached_overlay {
            let painter = ui.painter_at(rect);
            if st.show_pins && overlay.field_available {
                paint_extreme_pins(&painter, overlay, project);
            }
            if let Some(hit) = &st.probe {
                paint_probe(&painter, overlay, hit, project);
            }
        }
    }
    if !st.open {
        st.panel_rect = None;
        st.hovered_bc_idx = None;
        st.hovered_load_idx = None;
        return Vec::new();
    }
    panel::show_card(st, session, ui, rect)
}

/// Draw the active 3D result contour overlay and the setup glyphs into `GpuScene`.
pub fn draw(st: &State, sc: &mut GpuScene) {
    let valid = st.is_overlay_valid();
    if valid && let Some(overlay) = &st.cached_overlay {
        let range = overlay.active_range(st.range_override);
        draw_overlay(overlay, sc, DrawOptions { style: st.style, range, show_edges: st.show_mesh_edges });
    }
    if st.glyphs_wanted()
        && let Some(g) = &st.glyphs
    {
        // Face highlights veil the result bands, so after solving only the hovered row's show.
        draw_setup_glyphs(g, sc, !valid);
    }
}

/// Active shader `AnalysisMode` when the smooth FEA contour overlay is visible and valid
/// (banded contours are plain colours and need none).
#[must_use]
pub fn analysis_mode(st: &State) -> Option<AnalysisMode> {
    if !st.is_overlay_valid() {
        return None;
    }
    st.cached_overlay.as_ref().and_then(|o| overlay_analysis_mode(st.style, o.active_range(st.range_override)))
}

/// Scene cache revision key while the FEA overlay or setup glyphs are drawn.
#[must_use]
pub fn scene_key(st: &State) -> Option<u64> {
    (st.is_overlay_valid() || (st.glyphs_wanted() && st.glyphs.is_some())).then_some(st.revision)
}

/// Whether the undeformed CAD body `name` should be hidden while its FEA contour overlay is drawn.
#[must_use]
pub fn hides_body(st: &State, name: &str) -> bool {
    st.is_overlay_valid() && st.cached_overlay.as_ref().is_some_and(|o| o.body == name)
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use fx_fea_types::{FieldLocation, NamedScalarField, StalenessKeys, SurfaceFrame, WireResultSummary, WireSurfaceField};

    pub(crate) fn sample_surface_field() -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| {
            let min_val = values.iter().copied().fold(f32::INFINITY, f32::min);
            let max_val = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            NamedScalarField { name: name.into(), unit: unit.into(), location: FieldLocation::Node, min_val, max_val, values }
        };
        WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.1, 0.01, 0.0]],
            tri_indices: vec![[0, 1, 2], [1, 3, 2]],
            tri_face: vec![0, 1],
            face_names: vec!["F1:base".into(), "F1:end".into()],
            element_edges: vec![[0, 1], [1, 3], [3, 2], [2, 0]],
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0, 0.0, 0.0], [5e-6, 0.0, 0.0], [0.0, 0.0, 0.0], [4e-6, 0.0, 0.0]],
                max_displacement_m: 5e-6,
                fields: vec![
                    node(fx_fea_types::FIELD_VON_MISES_AVG, "Pa", vec![8e6, 12e6, 9e6, 10e6]),
                    NamedScalarField {
                        name: fx_fea_types::FIELD_VON_MISES_UNAVG.into(),
                        unit: "Pa".into(),
                        location: FieldLocation::TriangleCorner,
                        min_val: 7e6,
                        max_val: 13e6,
                        values: vec![7e6, 13e6, 9e6, 11e6, 10e6, 8.5e6],
                    },
                    node(fx_fea_types::FIELD_PRINCIPAL_MAX, "Pa", vec![9e6, 13e6, 9.5e6, 11e6]),
                    node(fx_fea_types::FIELD_PRINCIPAL_MIN, "Pa", vec![-1e6, -2e6, -0.5e6, -1.5e6]),
                ],
            }],
        }
    }

    pub(crate) fn sample_completed_solve(study_id: &str, body: &str) -> CompletedSolve {
        CompletedSolve {
            study_id: study_id.to_owned(),
            body: body.to_owned(),
            cached: false,
            staleness: StalenessKeys::default(),
            inferred_face_warnings: Vec::new(),
            summary: WireResultSummary {
                protocol_version: fx_fea_types::PROTOCOL_VERSION,
                job_id: "job-1".into(),
                study_id: study_id.to_owned(),
                node_count: 10,
                element_count: 4,
                dof_count: 30,
                equation_count: 24,
                factor_entries: 100,
                mesh_volume_m3: 1e-5,
                cad_volume_error_rel: Some(0.0),
                min_scaled_jacobian: 0.8,
                straightened_edges: 0,
                unsnapped_vertices: 0,
                max_displacement_m: 5e-6,
                max_von_mises_pa: 12e6,
                min_safety_factor: Some(20.8),
                applied_force_n: [1000.0, 0.0, 0.0],
                reaction_force_n: [-1000.0, 0.0, 0.0],
                equilibrium_error_rel: 1e-12,
                strain_energy_j: 0.0025,
                mesh_elapsed_ms: 10,
                solve_elapsed_ms: 5,
                warnings: Vec::new(),
                surface_field_file: Some("surface_field.bin".into()),
                surface_max_von_mises_pa: 10e6,
                stress_is_nodal_averaged: true,
                worker_fingerprint: "p2:0.2.0:test:test".into(),
                mesh_quality: None,
                stress_jump: None,
                volume_vtu_file: None,
            },
            surface_field: Some(sample_surface_field()),
        }
    }

    pub(crate) fn armed_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = State {
            open: true,
            show_overlay: true,
            selected_study_id: Some(study_id.to_owned()),
            result_session_uid: Some(session.uid),
            result_doc_revision: Some(session.doc_revision()),
            result_study_id: Some(study_id.to_owned()),
            last_seen_session_uid: Some(session.uid),
            last_seen_doc_revision: Some(session.doc_revision()),
            last_seen_study_id: Some(study_id.to_owned()),
            status: ResultStatus::UpToDate,
            last_result: Some(sample_completed_solve(study_id, body)),
            ..Default::default()
        };
        st.rebuild_overlay();
        st
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_support::{armed_state, sample_surface_field};

    #[test]
    fn overlay_builds_deformed_banded_contour_without_shader_mode() {
        let sf = sample_surface_field();
        let ov = build_overlay("Bar".into(), &sf, ResultQuantity::VonMisesAvgMpa, 100.0, None);
        assert_eq!(ov.positions_mm.len(), 4);
        assert!((ov.positions_mm[1][0] - 100.5).abs() < 1e-4, "expected 100.5 mm deformed x, got {}", ov.positions_mm[1][0]);
        assert_eq!(ov.field_max, 12.0);
        assert_eq!(ov.field_min, 8.0);
        assert_eq!(overlay_analysis_mode(ContourStyle::Banded, ov.active_range(None)), None);
        match overlay_analysis_mode(ContourStyle::Smooth, ov.active_range(None)) {
            Some(AnalysisMode::Thickness { low, high, clip_low, focus }) => {
                assert!(!clip_low && !focus);
                assert!(high > low && high > 12.0);
            }
            other => panic!("expected Thickness mode, got {other:?}"),
        }
    }

    #[test]
    fn analysis_mode_follows_contour_style() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(analysis_mode(&st).is_none(), "banded contours never touch the shader mode");
        st.style = ContourStyle::Smooth;
        assert!(analysis_mode(&st).is_some());
        let mut sc = GpuScene::default();
        draw(&st, &mut sc);
        assert!(!sc.tris.is_empty());
    }

    #[test]
    fn hides_body_enforces_strict_result_identity() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(hides_body(&st, "Bar"));
        assert!(!hides_body(&st, "OtherBody"));
        assert!(scene_key(&st).is_some());
        st.style = ContourStyle::Smooth;
        assert!(analysis_mode(&st).is_some());

        // 1. Non-UpToDate status immediately reveals live CAD body.
        st.status = ResultStatus::Checking;
        assert!(!hides_body(&st, "Bar"));
        assert!(scene_key(&st).is_none());
        assert!(analysis_mode(&st).is_none());

        st.status = ResultStatus::Stale { reason: "Edited".into() };
        assert!(!hides_body(&st, "Bar"));

        st.status = ResultStatus::BrokenBc { missing_faces: vec!["F1:-x".into()] };
        assert!(!hides_body(&st, "Bar"));

        st.status = ResultStatus::Failed { message: "boom".into(), wire_error: None };
        assert!(!hides_body(&st, "Bar"));

        // Restore UpToDate -> hidden again.
        st.status = ResultStatus::UpToDate;
        assert!(hides_body(&st, "Bar"));

        // 2. Study selection mismatch immediately reveals live CAD body.
        st.selected_study_id = Some("study-2".into());
        assert!(!hides_body(&st, "Bar"));
        st.selected_study_id = Some("study-1".into());
        assert!(hides_body(&st, "Bar"));

        // 3. Session UID mismatch immediately reveals live CAD body.
        st.last_seen_session_uid = Some(session.uid.wrapping_add(1));
        assert!(!hides_body(&st, "Bar"));
        st.last_seen_session_uid = Some(session.uid);
        assert!(hides_body(&st, "Bar"));

        // 4. Document revision mismatch immediately reveals live CAD body.
        st.last_seen_doc_revision = Some(session.doc_revision().wrapping_add(1));
        assert!(!hides_body(&st, "Bar"));
    }

    #[test]
    fn tick_immediately_flips_up_to_date_to_checking_on_doc_revision_change_and_clears_on_session_switch() {
        let mut s1 = Session::new(solidcraft_engine::doc::Document::new("Part1"));
        // Attach a minimal study into s1's metadata so doc_revision change starts a check job.
        let study = fx_fea_types::FeaStudy {
            id: "study-1".into(),
            name: "Axial".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial { name: "Steel".into(), young_pa: 200e9, poisson: 0.3, density_kg_m3: None, yield_pa: None },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
        };
        let payload = fx_fea_types::FeaDocumentData { version: fx_fea_types::STUDY_SCHEMA_VERSION, studies: vec![study] };
        let val = serde_json::to_value(&payload).unwrap();
        s1.doc_mut().metadata.set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, val).unwrap();

        let mut st = armed_state(&s1, "study-1", "Bar");
        let ctx = egui::Context::default();
        assert!(hides_body(&st, "Bar"));

        // Mutating the document bumps doc_revision().
        let rev_before = s1.doc_revision();
        s1.doc_mut().name = "Edited Part".into();
        assert_ne!(s1.doc_revision(), rev_before);

        tick(&mut st, &s1, &ctx);
        assert_eq!(st.status, ResultStatus::Checking, "doc_revision change must flip UpToDate -> Checking immediately");
        assert!(!hides_body(&st, "Bar"), "live CAD body must be revealed immediately on doc_revision change");

        // Switching to a different session clears results and sets Empty.
        let s2 = Session::new(solidcraft_engine::doc::Document::new("Part2"));
        assert_ne!(s1.uid, s2.uid);
        tick(&mut st, &s2, &ctx);
        assert_eq!(st.status, ResultStatus::Empty);
        assert!(st.last_result.is_none());
        assert!(st.cached_overlay.is_none());
        assert!(!hides_body(&st, "Bar"));
    }

    fn report(study_id: &str, verdict: fx_fea_types::ConvergenceVerdict, withheld: bool) -> ConvergenceReport {
        ConvergenceReport {
            study_id: study_id.into(),
            body: "Bar".into(),
            tracked_target: None,
            levels: Vec::new(),
            disp_change_rel: 0.001,
            stress_change_rel: if withheld { 0.3 } else { 0.01 },
            verdict,
            safety_factor_withheld: withheld,
            safety_factor: (!withheld).then_some(19.5),
            explanation: "test".into(),
        }
    }

    #[test]
    fn a_probable_singularity_withholds_the_headline_safety_factor() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Value(20.8), "a single solve shows its own safety factor");

        st.last_convergence = Some(report("study-1", fx_fea_types::ConvergenceVerdict::ProbablySingular, true));
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Withheld);

        st.last_convergence = Some(report("study-1", fx_fea_types::ConvergenceVerdict::Converged, false));
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Value(19.5), "a converged study's safety factor wins");

        // Another study's report never speaks for these results.
        st.last_convergence = Some(report("study-2", fx_fea_types::ConvergenceVerdict::ProbablySingular, true));
        assert!(st.current_convergence().is_none());
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Value(20.8));

        assert_eq!(panel::stress_jump_level(0.05), 0);
        assert_eq!(panel::stress_jump_level(0.12), 1);
        assert_eq!(panel::stress_jump_level(0.4), 2);
        assert_eq!(panel::stress_jump_level(f64::NAN), 2);
        assert_eq!(panel::verdict_badge(fx_fea_types::ConvergenceVerdict::ProbablySingular).1, 2);
    }

    #[test]
    fn mesh_study_and_export_notice_clear_when_the_results_identity_changes() {
        let mut s1 = Session::new(solidcraft_engine::doc::Document::new("Part1"));
        let ctx = egui::Context::default();
        let arm = |s: &Session| {
            let mut st = armed_state(s, "study-1", "Bar");
            st.last_convergence = Some(report("study-1", fx_fea_types::ConvergenceVerdict::ProbablySingular, true));
            st.last_export_notice = Some("Saved /tmp/x.vtu".into());
            st.last_converge_error = Some("old".into());
            st
        };

        // Document revision change.
        let mut st = arm(&s1);
        s1.doc_mut().name = "Edited".into();
        tick(&mut st, &s1, &ctx);
        assert!(st.last_convergence.is_none() && st.last_export_notice.is_none() && st.last_converge_error.is_none());
        assert_ne!(headline_safety_factor(&st), HeadlineSafetyFactor::Withheld);

        // Study selection change.
        let mut st = arm(&s1);
        st.selected_study_id = Some("study-2".into());
        tick(&mut st, &s1, &ctx);
        assert!(st.last_convergence.is_none() && st.last_export_notice.is_none());

        // Session switch.
        let mut st = arm(&s1);
        let s2 = Session::new(solidcraft_engine::doc::Document::new("Part2"));
        tick(&mut st, &s2, &ctx);
        assert!(st.last_convergence.is_none() && st.last_export_notice.is_none());

        // Escape cancels a running mesh study as it does a solve.
        let mut st = arm(&s1);
        assert!(!cancel(&mut st), "nothing running yet");
        assert!(!st.is_converging());
    }

    #[test]
    fn exports_refuse_missing_or_stale_results_and_say_why() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = State::default();
        assert!(export_vtu_selected(&mut st).is_err());
        assert!(st.export_notice_is_error && st.last_export_notice.as_deref().is_some_and(|n| n.contains("Solve")));

        let mut st = armed_state(&session, "study-1", "Bar");
        st.status = ResultStatus::Stale { reason: "Edited".into() };
        assert!(export_report_selected(&mut st, &session).is_err());
        assert!(st.last_export_notice.as_deref().is_some_and(|n| n.contains("out of date")));

        // Mesh study needs a study with a support and a load.
        let mut st = State::default();
        assert!(converge_selected(&mut st, &session).is_err());
        assert!(!st.is_converging());
    }

    #[test]
    fn a_converge_reply_adopts_the_fine_results_and_its_report() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let done = crate::tests_support::sample_completed_solve("study-1", "Bar");
        let reply = serde_json::json!({
            "study_id": "study-1",
            "body": "Bar",
            "report": report("study-1", fx_fea_types::ConvergenceVerdict::ProbablySingular, true),
            "fine_summary": done.summary,
            "staleness": done.staleness,
        });
        let mut st = State::default();
        load_converge_result(&mut st, &session, &reply);
        assert_eq!(st.status, ResultStatus::UpToDate);
        assert_eq!(st.result_study_id.as_deref(), Some("study-1"));
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Withheld);
        assert!(st.probe_point_m().is_none(), "no probe placed");
    }
}
