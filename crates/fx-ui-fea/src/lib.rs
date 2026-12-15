//! SolidCraft FEA Simulation UI crate (Layer 5).
//!
//! Holds the floating Simulation card, shared face-picking bridge, non-blocking off-thread
//! `FeaSolveJob` polling, and 3D stress/displacement contour overlay builder.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod overlay;
pub mod panel;

use fx_engine_fea::worker::{CompletedSolve, FeaSolveJob};
use fx_fea_types::FeaStudy;
use serde_json::Value;
use solidcraft_engine::{Sel, Session};
use solidcraft_exchange::Tolerance;
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

use crate::overlay::{OverlayMesh, ResultQuantity, build_overlay, draw_overlay, overlay_analysis_mode};

/// A SolidCraft face picked via the shared selection model, resolved to its persistent `FaceName`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFace {
    pub body: String,
    pub face_name: String,
    pub inferred: bool,
}

/// Persistent UI state kept between frames inside `SolveApp::plugins.fea`.
pub struct State {
    pub open: bool,
    pub selected_study_id: Option<String>,
    pub draft_study_name: String,
    pub draft_body: String,
    pub draft_material_idx: usize,
    pub draft_force_n: [f64; 3],
    pub draft_pressure_mpa: f64,
    pub show_overlay: bool,
    pub quantity: ResultQuantity,
    pub deform_scale: f32,
    pub last_error: Option<String>,
    pub last_result: Option<CompletedSolve>,
    pub cached_overlay: Option<OverlayMesh>,
    pub revision: u64,
    job: Option<FeaSolveJob>,
    job_session_uid: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            selected_study_id: None,
            draft_study_name: "Static Study".to_owned(),
            draft_body: String::new(),
            draft_material_idx: 0,
            draft_force_n: [1000.0, 0.0, 0.0],
            draft_pressure_mpa: 10.0,
            show_overlay: true,
            quantity: ResultQuantity::VonMisesMpa,
            deform_scale: 0.0,
            last_error: None,
            last_result: None,
            cached_overlay: None,
            revision: 0,
            job: None,
            job_session_uid: None,
        }
    }
}

impl State {
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.job.is_some()
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    /// Launch a non-blocking background solve on `study`.
    pub fn start_job(&mut self, session: &Session, study: FeaStudy) {
        self.cancel_job();
        self.last_error = None;
        let doc_json = session.doc.to_json();
        self.job = Some(FeaSolveJob::start(doc_json, study, Tolerance::default(), None, None, false));
        self.job_session_uid = Some(session.uid);
    }

    /// Cancel an active solve job, returning `true` if one was running.
    pub fn cancel_job(&mut self) -> bool {
        if let Some(job) = self.job.take() {
            job.cancel();
            self.job_session_uid = None;
            true
        } else {
            false
        }
    }

    /// Rebuild the GPU overlay mesh from `last_result` with the current quantity and deformation scale.
    pub fn rebuild_overlay(&mut self) {
        let Some(res) = &self.last_result else {
            self.cached_overlay = None;
            self.bump_revision();
            return;
        };
        let Some(sf) = &res.surface_field else {
            self.cached_overlay = None;
            self.bump_revision();
            return;
        };
        let prev_normals = self.cached_overlay.as_ref().map(|o| o.normals.as_slice());
        self.cached_overlay = Some(build_overlay(res.body.clone(), sf, self.quantity, self.deform_scale, prev_normals));
        self.bump_revision();
    }
}

/// Toggle or set panel visibility (`sim.panel`).
pub fn set_open(st: &mut State, visible: Option<bool>) {
    st.open = visible.unwrap_or(!st.open);
}

/// Adopt a `sim.solve` command reply into the live viewport overlay (for command palette / MCP / control channel).
pub fn load_command_result(st: &mut State, reply: &Value) {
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
    st.selected_study_id = Some(study_id.clone());
    st.last_error = None;
    st.last_result = Some(CompletedSolve { study_id, body, cached, staleness, inferred_face_warnings, summary, surface_field });
    st.deform_scale = auto_scale;
    st.show_overlay = true;
    st.open = true;
    st.rebuild_overlay();
}

/// Cancel an active background FEA solve (Escape key hook).
pub fn cancel(st: &mut State) -> bool {
    st.cancel_job()
}

/// Poll any running background FEA solve without blocking the window thread.
pub fn tick(st: &mut State, session: &Session, ctx: &egui::Context) {
    if let Some(uid) = st.job_session_uid
        && uid != session.uid
    {
        st.cancel_job();
        return;
    }
    let finished = match st.job.as_mut() {
        Some(job) => job.try_poll(),
        None => return,
    };
    match finished {
        None => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        Some(Ok(completed)) => {
            st.job = None;
            st.job_session_uid = None;
            st.last_error = None;
            st.last_result = Some(completed);
            st.show_overlay = true;
            st.rebuild_overlay();
            ctx.request_repaint();
        }
        Some(Err(err)) => {
            st.job = None;
            st.job_session_uid = None;
            if err != "simulation cancelled" {
                st.last_error = Some(err);
            }
            ctx.request_repaint();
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

/// Show the floating Simulation panel and return command actions to run via `app.run`.
pub fn show(st: &mut State, session: &Session, ui: &mut egui::Ui, rect: egui::Rect) -> Vec<(String, Value)> {
    panel::show_card(st, session, ui, rect)
}

/// Draw the active 3D stress/displacement contour overlay into `GpuScene`.
pub fn draw(st: &State, sc: &mut GpuScene) {
    if st.show_overlay
        && let Some(overlay) = &st.cached_overlay
    {
        draw_overlay(overlay, sc);
    }
}

/// Active shader `AnalysisMode` when the FEA contour overlay is visible.
#[must_use]
pub fn analysis_mode(st: &State) -> Option<AnalysisMode> {
    if st.show_overlay { st.cached_overlay.as_ref().map(overlay_analysis_mode) } else { None }
}

/// Scene cache revision key when the FEA overlay is visible.
#[must_use]
pub fn scene_key(st: &State) -> Option<u64> {
    (st.show_overlay && st.cached_overlay.is_some()).then_some(st.revision)
}

/// Whether the undeformed CAD body `name` should be hidden while its FEA contour overlay is drawn.
#[must_use]
pub fn hides_body(st: &State, name: &str) -> bool {
    st.show_overlay && st.cached_overlay.as_ref().is_some_and(|o| o.body == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::WireSurfaceField;

    #[test]
    fn overlay_builds_and_sets_safe_thickness_bounds() {
        let sf = WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0]],
            displacements_m: vec![[0.0, 0.0, 0.0], [5e-6, 0.0, 0.0], [0.0, 0.0, 0.0]],
            von_mises_pa: vec![10e6, 10e6, 10e6],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            min_von_mises_pa: 10e6,
            max_von_mises_pa: 10e6,
            max_displacement_m: 5e-6,
        };
        let ov = build_overlay("Bar".into(), &sf, ResultQuantity::VonMisesMpa, 100.0, None);
        assert_eq!(ov.positions_mm.len(), 3);
        assert!((ov.positions_mm[1][0] - 100.5).abs() < 1e-4, "expected 100.5 mm deformed x, got {}", ov.positions_mm[1][0]);
        assert!((ov.values[0] - 10.0).abs() < 1e-4);
        match overlay_analysis_mode(&ov) {
            AnalysisMode::Thickness { low, high, clip_low, focus } => {
                assert!(!clip_low && !focus);
                assert!(high > low && high > 10.0);
            }
            other => panic!("expected Thickness mode, got {other:?}"),
        }
    }
}
