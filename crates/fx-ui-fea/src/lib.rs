//! SolidCraft FEA Simulation UI crate (Layer 5).
//!
//! Holds the floating Simulation card, shared face-picking bridge, non-blocking off-thread
//! `FeaSolveJob` & `FeaCheckJob` polling, strict result identity invalidation, the 3D result
//! contour overlay (per-pixel scientific palettes, isolines, safety factor, scale modes, the
//! undeformed ghost, result vectors and a viewport colour bar), support/load glyphs, and `MAX` / `MIN` pins with a click probe, plus the
//! trust tools: the 3-level mesh study (`FeaConvergeJob`), the safety assessment for each
//! stress result, and `.vtu` / HTML report exports of the results on screen. Modal and linear buckling
//! results show one mode shape at a time, animated harmonically with a sine lookup table. Tied
//! multi-body studies bind bodies by stable occurrence-path keys, draw every body's glyphs and
//! bonded ties, and suggest ties off the window thread (`FeaSuggestJob`). Steady thermal and
//! thermal stress studies add temperature and heat-flux contours, thermal boundary conditions
//! and loads with their own glyphs, and the heat balance. Nonlinear static studies (Phase 4A) add
//! plasticity (a hardening modulus), unilateral contact pairs with their glyphs, plastic strain and
//! contact pressure contours, and a load-history scrubber over the converged increments with an
//! inline load–displacement curve. A parametric design sweep (`FeaSweepJob`) solves the selected
//! study at several values of one user parameter off the window thread.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod export_job;
pub mod glyphs;
pub mod overlay;
pub mod panel;
pub mod pins;
#[cfg(not(target_arch = "wasm32"))]
pub mod reveal;
pub mod solver_status;
pub mod units;

use std::collections::BTreeMap;
use std::sync::Arc;

pub use fx_engine_fea::material_needs::{
    MaterialGap, heats_cfd_solid, material_gap, material_gap_of, needs_conductivity, needs_density, needs_expansion, needs_mass, needs_specific_heat,
    reads_density,
};
use fx_engine_fea::optimize::OptimizeRequest;
use fx_engine_fea::sweep::SweepRequest;
use fx_engine_fea::worker::{CancelHandle, CheckOutcome, CompletedSolve, ConvergeRequest, FeaCheckJob, FeaConvergeJob, FeaSolveJob, FeaSuggestJob};
pub use fx_engine_fea::{single_body_cad_material, solve_materials};
use fx_fea_types::{
    ConvergenceReport, FeaBodyKey, FeaStudy, OptimizeConstraints, OptimizeObjective, OptimizeReport, OptimizeVariable, SweepReport, WireAnalysisType,
    WireConstraint, WireError, WireLoad, WireLocalMeshSize, WireMaterial, WireProgress, WireTieSuggestion, default_buckle_modes,
    default_damping_ratio, default_harmonic_points, default_modal_modes, default_reference_temp_c, default_theta,
};
use serde_json::Value;
use solidcraft_engine::{Sel, Session};
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

use crate::export_job::{ExportKind, ExportOutcome, ExportTask, FeaExportJob, HtmlExportTask, MAX_CONCURRENT_EXPORTS};

use crate::glyphs::{GlyphKey, Hovered, SetupGlyphs, build_from_world, draw_result_vectors, draw_setup_glyphs, draw_streamlines};
use crate::overlay::{
    BodyYields, ContourStyle, DrawOptions, FrameSel, OverlayMesh, OverlayRequest, PaletteChoice, ResolvedScale, ResultQuantity, ScaleMode,
    ScaleSettings, SectionCut, auto_deform_scale, auto_deform_scale_for_frame, build_overlay_with, draw_overlay, resolve_scale, scalar_field_mode,
    section_plane,
};
use crate::pins::{PathSample, ProbeHit, ProjectFn, paint_extreme_pins, paint_path, paint_probe, probe_at_screen_pos, refresh_probe, sample_path};

/// A SolidCraft face picked via the shared selection model, resolved to its persistent `FaceName`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFace {
    pub body: String,
    pub face_name: String,
    pub inferred: bool,
    /// The picked body's stable key (definition and occurrence path), for multi-body studies.
    pub body_key: Option<FeaBodyKey>,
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

/// The kind of analysis a study runs, as the panel's Study Type selector offers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StudyKind {
    /// Linear static stress.
    #[default]
    Static,
    /// Natural frequencies and mode shapes.
    Modal,
    /// Linear buckling load factors and mode shapes.
    Buckling,
    /// Steady heat conduction: temperatures and heat flux.
    Thermal,
    /// Steady heat conduction, then the static stress of the thermal expansion it causes.
    ThermalStress,
    /// Incremental nonlinear static: large deformation, plasticity and contact.
    Nonlinear,
    /// Transient heat conduction: temperatures over time from a uniform start.
    TransientThermal,
    /// Steady-state vibration amplitude over a frequency sweep (frequency response).
    Harmonic,
    /// SIMP topology optimization: where material carries the load, at a kept volume fraction.
    Topology,
    /// Explicit dynamics drop test: the part falls onto a rigid floor, stress over time.
    DropTest,
    /// Random vibration: the 1σ (RMS) and 3σ response to a base acceleration PSD.
    RandomPsd,
    /// Fluid flow through or around the part, with optional conjugate heat transfer.
    Cfd,
}

impl StudyKind {
    /// Every kind, in the selector's order.
    pub const ALL: &'static [StudyKind] = &[
        StudyKind::Static,
        StudyKind::Modal,
        StudyKind::Buckling,
        StudyKind::Thermal,
        StudyKind::ThermalStress,
        StudyKind::Nonlinear,
        StudyKind::TransientThermal,
        StudyKind::Harmonic,
        StudyKind::Topology,
        StudyKind::DropTest,
        StudyKind::RandomPsd,
        StudyKind::Cfd,
    ];

    /// The kind of `analysis`.
    #[must_use]
    pub const fn of(analysis: &WireAnalysisType) -> Self {
        match analysis {
            WireAnalysisType::Static => StudyKind::Static,
            WireAnalysisType::Modal { .. } => StudyKind::Modal,
            WireAnalysisType::Buckle { .. } => StudyKind::Buckling,
            WireAnalysisType::Thermal => StudyKind::Thermal,
            WireAnalysisType::ThermalStress { .. } => StudyKind::ThermalStress,
            WireAnalysisType::NonlinearStatic { .. } => StudyKind::Nonlinear,
            WireAnalysisType::TransientThermal { .. } => StudyKind::TransientThermal,
            WireAnalysisType::Harmonic { .. } => StudyKind::Harmonic,
            WireAnalysisType::TopologyOpt { .. } => StudyKind::Topology,
            WireAnalysisType::DropTest { .. } => StudyKind::DropTest,
            WireAnalysisType::RandomVibration { .. } => StudyKind::RandomPsd,
            WireAnalysisType::CfdFlow { .. } => StudyKind::Cfd,
        }
    }

    /// The selector index of this kind.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            StudyKind::Static => 0,
            StudyKind::Modal => 1,
            StudyKind::Buckling => 2,
            StudyKind::Thermal => 3,
            StudyKind::ThermalStress => 4,
            StudyKind::Nonlinear => 5,
            StudyKind::TransientThermal => 6,
            StudyKind::Harmonic => 7,
            StudyKind::Topology => 8,
            StudyKind::DropTest => 9,
            StudyKind::RandomPsd => 10,
            StudyKind::Cfd => 11,
        }
    }

    /// The kind at selector index `idx` (out of range: static).
    #[must_use]
    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or_default()
    }

    /// A new study's analysis of this kind, with default settings.
    #[must_use]
    pub fn default_analysis(self) -> WireAnalysisType {
        match self {
            StudyKind::Static => WireAnalysisType::Static,
            StudyKind::Modal => WireAnalysisType::Modal { modes: default_modal_modes(), min_hz: None, max_hz: None },
            StudyKind::Buckling => WireAnalysisType::Buckle { modes: default_buckle_modes(), shift: None },
            StudyKind::Thermal => WireAnalysisType::Thermal,
            StudyKind::ThermalStress => WireAnalysisType::ThermalStress { reference_temp_c: default_reference_temp_c() },
            StudyKind::Nonlinear => WireAnalysisType::nonlinear_default(),
            StudyKind::TransientThermal => WireAnalysisType::TransientThermal {
                end_time_s: DEFAULT_TRANSIENT_END_TIME_S,
                dt_s: DEFAULT_TRANSIENT_DT_S,
                initial_temp_c: default_reference_temp_c(),
                theta: default_theta(),
            },
            StudyKind::Harmonic => WireAnalysisType::Harmonic {
                start_hz: DEFAULT_HARMONIC_START_HZ,
                stop_hz: DEFAULT_HARMONIC_STOP_HZ,
                points: default_harmonic_points(),
                damping_ratio: default_damping_ratio(),
                log_spacing: false,
            },
            StudyKind::Topology => WireAnalysisType::topology_default(),
            StudyKind::DropTest => WireAnalysisType::drop_test_default(),
            StudyKind::RandomPsd => WireAnalysisType::random_vibration_default(DEFAULT_PSD_TABLE.to_vec()),
            StudyKind::Cfd => WireAnalysisType::cfd_default(),
        }
    }

    /// The kind solves temperatures (thermal, thermal stress or transient thermal).
    #[must_use]
    pub const fn uses_thermal(self) -> bool {
        matches!(self, StudyKind::Thermal | StudyKind::ThermalStress | StudyKind::TransientThermal)
    }
}

/// The study picker's four groups of study kinds, each a short row of chips: picking a group
/// shows its kinds, so the picker never needs more width than its widest group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyCategory {
    /// Static, nonlinear, buckling and topology: loads held still.
    Structural,
    /// Modal, harmonic, random vibration and drop test: motion and inertia.
    Dynamics,
    /// Steady thermal, thermal stress and transient thermal.
    Thermal,
    /// CFD airflow.
    Fluids,
}

impl StudyCategory {
    /// Every group, in the picker's order.
    pub const ALL: [StudyCategory; 4] = [StudyCategory::Structural, StudyCategory::Dynamics, StudyCategory::Thermal, StudyCategory::Fluids];

    /// The group's chip text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            StudyCategory::Structural => "Structural",
            StudyCategory::Dynamics => "Dynamics",
            StudyCategory::Thermal => "Thermal",
            StudyCategory::Fluids => "Fluids",
        }
    }

    /// The group's kinds, in their chips' order; the first is what picking the group switches to.
    #[must_use]
    pub const fn kinds(self) -> &'static [StudyKind] {
        match self {
            StudyCategory::Structural => &[StudyKind::Static, StudyKind::Nonlinear, StudyKind::Buckling, StudyKind::Topology],
            StudyCategory::Dynamics => &[StudyKind::Modal, StudyKind::Harmonic, StudyKind::RandomPsd, StudyKind::DropTest],
            StudyCategory::Thermal => &[StudyKind::Thermal, StudyKind::ThermalStress, StudyKind::TransientThermal],
            StudyCategory::Fluids => &[StudyKind::Cfd],
        }
    }

    /// The group `kind` belongs to.
    #[must_use]
    pub const fn of(kind: StudyKind) -> Self {
        match kind {
            StudyKind::Static | StudyKind::Nonlinear | StudyKind::Buckling | StudyKind::Topology => StudyCategory::Structural,
            StudyKind::Modal | StudyKind::Harmonic | StudyKind::RandomPsd | StudyKind::DropTest => StudyCategory::Dynamics,
            StudyKind::Thermal | StudyKind::ThermalStress | StudyKind::TransientThermal => StudyCategory::Thermal,
            StudyKind::Cfd => StudyCategory::Fluids,
        }
    }

    /// The kind after picking this group with `current` chosen: `current` when it is already in
    /// the group (the group's chips just show), else the group's first kind.
    #[must_use]
    pub fn pick(self, current: StudyKind) -> StudyKind {
        if StudyCategory::of(current) == self { current } else { self.kinds().first().copied().unwrap_or(current) }
    }
}

/// A new transient thermal study's simulated time span (10 minutes).
pub const DEFAULT_TRANSIENT_END_TIME_S: f64 = 600.0;
/// A new transient thermal study's time step (60 steps over the default span).
pub const DEFAULT_TRANSIENT_DT_S: f64 = 10.0;
/// A new harmonic study's first frequency.
pub const DEFAULT_HARMONIC_START_HZ: f64 = 10.0;
/// A new harmonic study's last frequency.
pub const DEFAULT_HARMONIC_STOP_HZ: f64 = 1000.0;
/// A new random vibration study's input: a flat 0.01 g²/Hz from 20 to 2000 Hz.
pub const DEFAULT_PSD_TABLE: [[f64; 2]; 2] = [[20.0, 0.01], [2000.0, 0.01]];

/// A copy of one setup item being edited in place in the panel; Save sends it back with
/// `sim.study.update`, Cancel drops it.
#[derive(Debug, Clone, PartialEq)]
pub enum SetupEditItem {
    Constraint(WireConstraint),
    Load(WireLoad),
    LocalSize(WireLocalMeshSize),
}

impl SetupEditItem {
    /// The row of `study` this kind of item sits at `index`, if there is one.
    #[must_use]
    pub fn row_in(&self, study: &FeaStudy, index: usize) -> Option<SetupEditItem> {
        match self {
            SetupEditItem::Constraint(_) => study.constraints.get(index).cloned().map(SetupEditItem::Constraint),
            SetupEditItem::Load(_) => study.loads.get(index).cloned().map(SetupEditItem::Load),
            SetupEditItem::LocalSize(_) => study.mesh.local_sizes.get(index).cloned().map(SetupEditItem::LocalSize),
        }
    }

    /// The item's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            SetupEditItem::Constraint(c) => c.name(),
            SetupEditItem::Load(l) => l.name(),
            SetupEditItem::LocalSize(l) => &l.name,
        }
    }
}

/// The design a draft belongs to: its session (design tab) and the document revision the draft
/// was last checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftOwner {
    pub session_uid: u64,
    pub doc_revision: u64,
}

impl DraftOwner {
    /// The design open in `session` now.
    #[must_use]
    pub fn of(session: &Session) -> Self {
        Self { session_uid: session.uid, doc_revision: session.doc_revision() }
    }
}

/// The item being edited: its design, its study, its index in that study's list, the row as it
/// was when editing began, and the working copy. Save writes the working copy back only while the
/// study's row still equals `original` in the same design ([`SetupEdit::check`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SetupEdit {
    pub owner: DraftOwner,
    pub study_id: String,
    pub index: usize,
    /// The row when editing began.
    pub original: SetupEditItem,
    pub item: SetupEditItem,
}

impl SetupEdit {
    /// A draft of `study`'s row `index` (`item`, as stored) in the design `owner`.
    #[must_use]
    pub fn new(owner: DraftOwner, study_id: &str, index: usize, item: SetupEditItem) -> Self {
        Self { owner, study_id: study_id.to_owned(), index, original: item.clone(), item }
    }

    /// Whether the draft may still be saved over `study`'s row in the design `now`: the same
    /// session and study, and the row still as it was when editing began (an undo or another
    /// edit may have changed or removed it). A newer revision with the row unchanged moves the
    /// draft to that revision.
    ///
    /// # Errors
    /// Why the draft is stale, in words for the panel.
    pub fn check(&mut self, now: DraftOwner, study: &FeaStudy) -> Result<(), String> {
        let name = self.original.name().to_owned();
        if self.owner.session_uid != now.session_uid {
            return Err(format!("`{name}` belongs to another design"));
        }
        if self.study_id != study.id {
            return Err(format!("`{name}` belongs to another study"));
        }
        match self.original.row_in(study, self.index) {
            None => return Err(format!("`{name}` is no longer in the study")),
            Some(row) if row != self.original => {
                return Err(format!("`{name}` changed (by an undo or another edit) since you started editing it"));
            }
            Some(_) => {}
        }
        self.owner = now;
        Ok(())
    }
}

/// A one-off note at the top of a study's setup: what a body removal took with it, or why a draft
/// was discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupNotice {
    pub study_id: String,
    pub text: String,
}

/// Persistent UI state kept between frames inside `SolveApp::plugins.fea`.
pub struct State {
    pub open: bool,
    pub selected_study_id: Option<String>,
    pub draft_study_name: String,
    pub draft_body: String,
    pub draft_material_idx: usize,
    /// The new study's analysis kind (Static | Modal | Buckling | Thermal | Thermal Stress | Nonlinear).
    pub draft_kind: StudyKind,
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
    /// A note at the top of the study's setup (dismissed with its `×`).
    pub setup_notice: Option<SetupNotice>,
    /// Focus the new-study name field on the next frame (the ribbon's New Study).
    pub focus_new_study: bool,
    /// The new-study form is open (`+ New`); with no study at all it shows regardless.
    pub creating_study: bool,
    pub show_overlay: bool,
    pub quantity: ResultQuantity,
    pub deform_scale: f32,
    /// A smooth palette ramp (default) or crisp bands.
    pub style: ContourStyle,
    /// How the colour scale's range is chosen (Custom holds a fixed range in display units).
    pub scale_mode: ScaleMode,
    /// Custom colour scale limits keyed by the effective rendered quantity (C1). When a frame
    /// falls back to a different quantity (e.g. Heat Flux -> Temperature, Plastic Strain -> von
    /// Mises), only limits stored for the actually rendered quantity apply, and stepping back
    /// restores the original quantity's limits automatically.
    pub custom_scale_limits: BTreeMap<ResultQuantity, (f32, f32)>,
    /// Which rendered quantity `scale_mode = ScaleMode::Custom { .. }` currently represents.
    custom_scale_owner: Option<ResultQuantity>,
    /// Per-`(study_id, control_id)` numeric drag drafts held across frames until release/commit
    /// so deferred-commit `DragValue` and slider widgets never revert on pointer release (C4).
    pub drag_drafts: BTreeMap<(String, String), f64>,
    /// Per study id, fatigue settings as typed that cannot be used yet. The panel's own edits of the
    /// study, such as a new `S_ut`, keep them; any other change of its fatigue settings ends them.
    pub fatigue_drafts: BTreeMap<String, panel::FatigueDraft>,
    /// [`ScaleMode::Custom`]: highlight values past the scale.
    pub custom_highlight: bool,
    /// Iso-Clip: dim the safe region so only the critical one stays coloured.
    pub iso_clip: bool,
    /// Topology results with Isolate: the density from which material reads as solid.
    pub solid_threshold: f32,
    /// The colour palette (Auto follows the quantity).
    pub palette_choice: PaletteChoice,
    /// Draw isolines over the contour.
    pub show_isolines: bool,
    /// The user's choice to draw the undeformed shape as a translucent ghost while the part is
    /// deformed. Kept across result kinds: a CFD result hides the ghost without changing it (see
    /// [`State::effective_show_ghost`]), so returning to a structural result restores the choice.
    pub user_show_ghost: bool,
    /// Draw heat-flux or displacement arrows over the contour.
    pub show_vectors: bool,
    /// Draw a CFD result's streamlines through the air around the part.
    pub show_streamlines: bool,
    /// Yield strengths of the result's bodies, for the safety factor and the yield-capped scale.
    pub body_yields: BodyYields,
    /// What `body_yields` was read for: session, revision and study.
    yields_key: Option<(u64, u64, String)>,
    /// The viewport colour bar's last screen rectangle (probe clicks there are the legend's).
    pub legend_rect: Option<egui::Rect>,
    /// Draw the mesh edges (Tet10 element boundaries, else the surface triangle edges) over the
    /// deformed contour, honouring the section cut and Isolate.
    pub show_wireframe: bool,
    /// Draw the min/max callout pins (the minimum safety factor, else the maximum and its minimum).
    pub show_minmax_pins: bool,
    /// Where the CFD streamline arrowheads sit along their lines, in `[0, 1)`; Play glides it.
    pub streamline_phase: f64,
    /// Draw support/load glyphs and bound-face highlights.
    pub show_glyphs: bool,
    /// A primary click in the viewport probes the nearest result node.
    pub probe_mode: bool,
    pub probe: Option<ProbeHit>,
    /// The section plane cutting the results open (set with [`State::set_section`]).
    pub section: SectionCut,
    /// A primary click in the viewport picks the path plot's point A, then B (never with `probe_mode`).
    pub path_mode: bool,
    /// The path's point A (a surface node).
    pub path_start: Option<u32>,
    /// The path's point B (a surface node).
    pub path_end: Option<u32>,
    /// The plotted field sampled along A → B ([`pins::sample_path`]), re-read with each overlay.
    pub path_samples: Vec<PathSample>,
    /// Yield strength of the active study's material (for the probe's local safety factor).
    pub yield_pa: Option<f64>,
    /// Panel rows under the pointer: their faces are highlighted brightly in 3D.
    pub hovered_bc_idx: Option<usize>,
    pub hovered_load_idx: Option<usize>,
    pub glyphs: Option<SetupGlyphs>,
    glyph_key: Option<GlyphKey>,
    /// The floating card's last screen rectangle (probe clicks there are the panel's).
    pub panel_rect: Option<egui::Rect>,
    pub last_result: Option<Arc<CompletedSolve>>,
    pub cached_overlay: Option<Arc<OverlayMesh>>,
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
    /// The file the last successful export wrote (for Reveal and Open while its notice shows).
    pub last_export_path: Option<std::path::PathBuf>,
    /// The study whose `×` was clicked and now asks to confirm the delete inline.
    pub pending_delete_study: Option<String>,
    /// What the last solver check found (`None`: not checked since the panel opened).
    pub solver_status: Option<solver_status::SolverStatus>,
    solver_check: Option<solver_status::SolverCheckJob>,
    /// Optional cache folder override for UI exports (`None`: the default FEA cache folder).
    pub export_cache_dir: Option<String>,
    export_jobs: Vec<FeaExportJob>,
    pending_export_completions: Vec<ExportOutcome>,
    /// The mode shown of a modal or buckling result (frame index: mode `active_mode_idx + 1`).
    pub active_mode_idx: usize,
    /// The mode shape is animating.
    pub anim_playing: bool,
    /// Animation phase in `[0, 1)`: a mode shape swings by `sin(2π phase)`, a static or thermal
    /// stress result ramps its load by [`load_ramp`] (full load at the rest phase, one half cycle).
    pub anim_phase: f32,
    /// Animation cycles per second.
    pub anim_speed_hz: f32,
    /// `egui` time of the last animated frame (`None` while not animating).
    anim_last_time: Option<f64>,
    /// The converged load increment shown of a nonlinear result (`None`: the final one).
    pub active_increment: Option<usize>,
    /// Fraction of an increment step accumulated while the increment playback runs.
    increment_clock: f32,
    /// A harmonic result's Play swings the shown frequency's response shape (`sin(2π phase)`)
    /// instead of stepping through the sweep's frequencies.
    pub harmonic_vibrate: bool,
    /// The animation was reset: the next mode result shown takes its display defaults again.
    anim_was_reset: bool,
    job: Option<FeaSolveJob>,
    check_job: Option<CheckJobHandle>,
    /// Only the latest hidden edit needs checking when the results become visible.
    check_deferred: bool,
    converge_job: Option<FeaConvergeJob>,
    /// A `sim.solve` or `sim.converge` an agent started without waiting ([`fx_engine_fea::jobs`]):
    /// the panel shows its progress and Stop, then its results.
    command_job: Option<CommandJob>,
    /// The confirmed-tie row under the pointer.
    pub hovered_tie_idx: Option<usize>,
    /// The contact-pair row under the pointer.
    pub hovered_contact_idx: Option<usize>,
    /// Candidate bonded ties from the last Suggest Ties run (never stored in the study until
    /// confirmed); cleared when the session, revision or selected study changes.
    pub tie_suggestions: Vec<WireTieSuggestion>,
    /// The study the suggestions are for.
    pub tie_suggestions_study: Option<String>,
    /// Why the last Suggest Ties run failed.
    pub tie_suggest_error: Option<String>,
    suggest_job: Option<FeaSuggestJob>,
    /// The user parameter the design sweep drives.
    pub sweep_param: String,
    /// The sweep's first value, in the parameter's unit.
    pub sweep_min: f64,
    /// The sweep's last value, in the parameter's unit.
    pub sweep_max: f64,
    /// How many evenly spaced values the sweep solves.
    pub sweep_steps: u32,
    sweep_job: Option<FeaSweepJob>,
    /// The last finished sweep (kept across parameter edits, so another point can be applied).
    pub sweep_report: Option<SweepReport>,
    /// Study + non-varied model fingerprint captured when the sweep was launched (C2).
    pub sweep_report_fingerprint: Option<DesignStudyFingerprint>,
    /// Cached `(session_uid, doc_revision, study_id, is_stale)` check for `sweep_report`.
    sweep_stale_cache: Option<(u64, u64, String, bool)>,
    /// Why the last sweep could not start or stopped.
    pub sweep_error: Option<String>,
    /// Points finished and points in all of the running sweep.
    pub sweep_progress: Option<(usize, usize)>,
    /// The Design Optimizer's settings.
    pub optimizer: OptimizerDraft,
    optimize_job: Option<FeaOptimizeJob>,
    /// The last finished optimization (kept across parameter edits, so its best design can be applied).
    pub optimize_report: Option<OptimizeReport>,
    /// Study + non-varied model fingerprint captured when the optimization was launched (C2).
    pub optimize_report_fingerprint: Option<DesignStudyFingerprint>,
    /// Cached `(session_uid, doc_revision, study_id, is_stale)` check for `optimize_report`.
    optimize_stale_cache: Option<(u64, u64, String, bool)>,
    /// Why the last optimization could not start or stopped.
    pub optimize_error: Option<String>,
    /// How far the running optimization is.
    pub optimize_progress: Option<OptimizeProgress>,
}

/// Deterministic fingerprint of a study's inputs plus the non-varied document state (excluding
/// only the expressions of the swept/optimized parameter(s)), used to mark sweep and optimization
/// reports historical/stale after edits to loads, supports, materials, or non-varied geometry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignStudyFingerprint {
    pub study_digest: String,
    pub model_digest: String,
}

/// Deterministic 128-bit FNV-1a digest + byte length, formatted as hex.
fn fnv1a_128_digest(bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}:{}", bytes.len())
}

/// Snapshot a deterministic fingerprint of `study_id`'s inputs (including effective solved
/// materials) and the non-varied document state in `session`, ignoring only the expressions of
/// user parameters listed in `varied_params` and unrelated studies in FEA metadata.
#[must_use]
pub fn design_study_fingerprint(session: &Session, study_id: &str, varied_params: &[&str]) -> DesignStudyFingerprint {
    let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == study_id);
    let effective_materials = study.as_ref().map(|s| solve_materials(session, s));
    let study_bytes = serde_json::to_vec(&(&study, &effective_materials)).unwrap_or_default();
    let study_digest = fnv1a_128_digest(&study_bytes);

    let mut normalized = (*session.doc).clone();
    for p in &mut normalized.params {
        if !p.model && varied_params.iter().any(|name| *name == p.name) {
            p.expr.clear();
        }
    }
    normalized.metadata.0.remove(fx_fea_types::FEA_METADATA_KEY);
    let model_json = normalized.to_json();
    let model_digest = fnv1a_128_digest(model_json.as_bytes());
    DesignStudyFingerprint { study_digest, model_digest }
}

/// Fewest designs the panel's optimizer evaluates.
pub const MIN_PANEL_OPTIMIZE_EVALS: u32 = 8;
/// Most designs the panel's optimizer evaluates.
pub const MAX_PANEL_OPTIMIZE_EVALS: u32 = 40;
/// Designs the panel's optimizer evaluates by default.
pub const DEFAULT_PANEL_OPTIMIZE_EVALS: u32 = 20;
const _: () = assert!(MAX_PANEL_OPTIMIZE_EVALS as usize <= fx_fea_types::MAX_OPTIMIZE_EVALS);
/// A newly ticked Min SF limit.
pub const DEFAULT_OPTIMIZE_MIN_SF: f64 = 2.0;
/// A newly ticked Max Disp limit (mm).
pub const DEFAULT_OPTIMIZE_MAX_DISP_MM: f64 = 1.0;
/// A newly ticked Min Freq limit (Hz).
pub const DEFAULT_OPTIMIZE_MIN_FREQ_HZ: f64 = 100.0;

/// The Design Optimizer card's settings: the driven parameters and their bounds, the objective,
/// the optional limits (in display units) and the evaluation budget.
#[derive(Debug, Clone, PartialEq)]
pub struct OptimizerDraft {
    /// 1 to [`fx_fea_types::MAX_OPTIMIZE_VARS`] user parameters, each with its bounds.
    pub variables: Vec<OptimizeVariable>,
    pub objective: OptimizeObjective,
    pub min_safety_factor: Option<f64>,
    pub max_displacement_mm: Option<f64>,
    pub min_first_freq_hz: Option<f64>,
    /// Most designs to evaluate, in [`MIN_PANEL_OPTIMIZE_EVALS`]`..=`[`MAX_PANEL_OPTIMIZE_EVALS`].
    pub max_evaluations: u32,
}

impl Default for OptimizerDraft {
    fn default() -> Self {
        Self {
            variables: Vec::new(),
            objective: OptimizeObjective::MinimizeMass,
            min_safety_factor: None,
            max_displacement_mm: None,
            min_first_freq_hz: None,
            max_evaluations: DEFAULT_PANEL_OPTIMIZE_EVALS,
        }
    }
}

impl OptimizerDraft {
    /// The limits in the engine's SI units (millimetres to metres).
    #[must_use]
    pub fn constraints(&self) -> OptimizeConstraints {
        OptimizeConstraints {
            min_safety_factor: self.min_safety_factor,
            max_displacement_m: self.max_displacement_mm.map(|mm| mm * 1e-3),
            max_von_mises_pa: None,
            min_first_freq_hz: self.min_first_freq_hz,
        }
    }

    /// The optimization of study `study_id` these settings ask for.
    #[must_use]
    pub fn request(&self, study_id: &str) -> OptimizeRequest {
        OptimizeRequest {
            study_id: study_id.to_owned(),
            variables: self.variables.clone(),
            objective: self.objective,
            constraints: self.constraints(),
            max_evaluations: Some(self.max_evaluations.clamp(MIN_PANEL_OPTIMIZE_EVALS, MAX_PANEL_OPTIMIZE_EVALS)),
            ..OptimizeRequest::default()
        }
    }

    /// Add the first of `params` (`(name, current value)`) not yet driven, bounded at half and one
    /// and a half times its value (±1 around zero). Returns whether one was added.
    pub fn add_variable(&mut self, params: &[(String, Option<f64>)]) -> bool {
        if self.variables.len() >= fx_fea_types::MAX_OPTIMIZE_VARS {
            return false;
        }
        let Some((name, value)) = params.iter().find(|(name, _)| !self.variables.iter().any(|v| v.name == *name)) else {
            return false;
        };
        let (min, max) = default_bounds(value.unwrap_or(0.0));
        self.variables.push(OptimizeVariable { name: name.clone(), min, max, initial: None });
        true
    }
}

/// Default optimizer bounds around `value`: half to one and a half times it (±1 around zero).
#[must_use]
pub fn default_bounds(value: f64) -> (f64, f64) {
    if !value.is_finite() || value.abs() < 1e-9 {
        return (-1.0, 1.0);
    }
    let (a, b) = (0.5 * value, 1.5 * value);
    (a.min(b), a.max(b))
}

/// How far a running optimization is: designs finished, the budget, and the best objective so far
/// (in the engine's unit: kg, m, Pa or Hz).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OptimizeProgress {
    pub done: usize,
    pub total: usize,
    pub best_objective: Option<f64>,
}

/// A design optimization's outcome: its report, or why it stopped.
type OptimizeOutcome = Result<OptimizeReport, String>;

/// Why the browser build cannot optimize.
pub const OPTIMIZE_BROWSER_REFUSAL: &str = "The design optimizer needs the native FEA worker and is not available in the browser yet";

/// Non-blocking background design optimization (the panel's form of `sim.optimize`): every design
/// is rebuilt and solved from a snapshot of the document, so the open design is never touched.
pub struct FeaOptimizeJob {
    pub study_id: String,
    pub session_uid: u64,
    pub doc_revision: u64,
    /// Snapshot of study + non-varied document inputs when this job launched (C2).
    pub fingerprint: Option<DesignStudyFingerprint>,
    total: usize,
    done: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The best objective so far as `f64` bits (NaN: none yet).
    best_bits: std::sync::Arc<std::sync::atomic::AtomicU64>,
    cancel: CancelHandle,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<OptimizeOutcome>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<OptimizeOutcome>,
}

impl FeaOptimizeJob {
    /// Spawn a background optimization of `request` over the design `doc_json`, tagged with
    /// `(session_uid, doc_revision)`.
    #[must_use]
    pub fn start(doc_json: String, request: OptimizeRequest, doc_revision: u64, session_uid: u64) -> Self {
        Self::start_with_fingerprint(doc_json, request, doc_revision, session_uid, None)
    }

    /// Spawn a background optimization carrying `fingerprint` so late completions after study or
    /// model edits stay marked historical/stale.
    #[must_use]
    pub fn start_with_fingerprint(
        doc_json: String,
        request: OptimizeRequest,
        doc_revision: u64,
        session_uid: u64,
        fingerprint: Option<DesignStudyFingerprint>,
    ) -> Self {
        let study_id = request.study_id.clone();
        let total = request.max_evaluations.map_or(fx_fea_types::DEFAULT_OPTIMIZE_EVALS, |n| n as usize);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let best_bits = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(f64::NAN.to_bits()));
        let cancel = CancelHandle::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_bg = cancel.clone();
            let (done_bg, best_bg) = (std::sync::Arc::clone(&done), std::sync::Arc::clone(&best_bits));
            // A failed spawn drops `tx`, which the poll reports as a stopped optimization.
            let _ = std::thread::Builder::new().name("fx-fea-optimize".into()).spawn(move || {
                let mut on_point = |index: usize, _: &fx_fea_types::OptimizePoint, best: Option<&fx_fea_types::OptimizePoint>| {
                    done_bg.store(index.saturating_add(1), std::sync::atomic::Ordering::SeqCst);
                    if let Some(v) = best.and_then(|b| b.objective_value).filter(|v| v.is_finite()) {
                        best_bg.store(v.to_bits(), std::sync::atomic::Ordering::SeqCst);
                    }
                };
                let outcome = fx_engine_fea::optimize::optimize_from_json(&doc_json, &request, Some(&cancel_bg), Some(&mut on_point));
                let _ = tx.send(outcome);
            });
            Self { study_id, session_uid, doc_revision, fingerprint, total, done, best_bits, cancel, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, request);
            Self {
                study_id,
                session_uid,
                doc_revision,
                fingerprint,
                total,
                done,
                best_bits,
                cancel,
                immediate: Some(Err(OPTIMIZE_BROWSER_REFUSAL.to_owned())),
            }
        }
    }

    /// Designs finished, the budget and the best objective so far.
    #[must_use]
    pub fn progress(&self) -> OptimizeProgress {
        let best = f64::from_bits(self.best_bits.load(std::sync::atomic::Ordering::SeqCst));
        OptimizeProgress {
            done: self.done.load(std::sync::atomic::Ordering::SeqCst).min(self.total),
            total: self.total,
            best_objective: best.is_finite().then_some(best),
        }
    }

    /// Cancel the running optimization (closing the current worker's stdin).
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<OptimizeOutcome> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The design optimization stopped unexpectedly".to_owned())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

/// A parametric design sweep's outcome: its report, or why it stopped.
type SweepOutcome = Result<SweepReport, String>;

/// Non-blocking background parametric design sweep (the panel's form of `sim.sweep`): every
/// point is rebuilt and solved from a snapshot of the design, so the open design is never touched.
pub struct FeaSweepJob {
    pub study_id: String,
    pub parameter: String,
    pub session_uid: u64,
    pub doc_revision: u64,
    /// Snapshot of study + non-varied document inputs when this job launched (C2).
    pub fingerprint: Option<DesignStudyFingerprint>,
    total: usize,
    done: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    cancel: CancelHandle,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<SweepOutcome>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<SweepOutcome>,
}

/// Why the browser build cannot sweep.
pub const SWEEP_BROWSER_REFUSAL: &str = "Parametric design sweeps need the native FEA worker and are not available in the browser yet";

impl FeaSweepJob {
    /// Spawn a background sweep of `request` over the design `doc_json`, tagged with
    /// `(session_uid, doc_revision)`.
    #[must_use]
    pub fn start(doc_json: String, request: SweepRequest, doc_revision: u64, session_uid: u64) -> Self {
        Self::start_with_fingerprint(doc_json, request, doc_revision, session_uid, None)
    }

    /// Spawn a background sweep carrying `fingerprint` so late completions after study or model
    /// edits stay marked historical/stale.
    #[must_use]
    pub fn start_with_fingerprint(
        doc_json: String,
        request: SweepRequest,
        doc_revision: u64,
        session_uid: u64,
        fingerprint: Option<DesignStudyFingerprint>,
    ) -> Self {
        let study_id = request.study_id.clone();
        let parameter = request.parameter.clone();
        let total = request.values.len();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cancel = CancelHandle::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_bg = cancel.clone();
            let done_bg = std::sync::Arc::clone(&done);
            // A failed spawn drops `tx`, which the poll reports as a stopped sweep.
            let _ = std::thread::Builder::new().name("fx-fea-sweep".into()).spawn(move || {
                let mut on_point = |index: usize, _: &fx_fea_types::SweepPoint| {
                    done_bg.store(index.saturating_add(1), std::sync::atomic::Ordering::SeqCst);
                };
                let outcome = fx_engine_fea::sweep::sweep_from_json(&doc_json, &request, Some(&cancel_bg), Some(&mut on_point));
                let _ = tx.send(outcome);
            });
            Self { study_id, parameter, session_uid, doc_revision, fingerprint, total, done, cancel, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, request);
            Self {
                study_id,
                parameter,
                session_uid,
                doc_revision,
                fingerprint,
                total,
                done,
                cancel,
                immediate: Some(Err(SWEEP_BROWSER_REFUSAL.to_owned())),
            }
        }
    }

    /// Points finished and points in all.
    #[must_use]
    pub fn progress(&self) -> (usize, usize) {
        (self.done.load(std::sync::atomic::Ordering::SeqCst).min(self.total), self.total)
    }

    /// Cancel the running sweep (closing the current worker's stdin).
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<SweepOutcome> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The design sweep stopped unexpectedly".to_owned())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

/// Default first value of a design sweep.
pub const DEFAULT_SWEEP_MIN: f64 = 5.0;
/// Default last value of a design sweep.
pub const DEFAULT_SWEEP_MAX: f64 = 20.0;
/// Default number of values a design sweep solves.
pub const DEFAULT_SWEEP_STEPS: u32 = 5;

/// Default mode-shape animation speed (cycles per second).
pub const DEFAULT_ANIM_SPEED_HZ: f32 = 0.75;
/// Fastest mode-shape animation (cycles per second).
pub const MAX_ANIM_SPEED_HZ: f32 = 10.0;
/// Longest animation step taken in one frame (s), so a stalled frame does not jump the phase.
const MAX_ANIM_STEP_S: f64 = 0.1;
/// Phase a freshly loaded mode shape is shown at: its peak deflection.
pub const PEAK_PHASE: f32 = 0.25;
/// Phase a static or thermal stress result rests at: full load ([`load_ramp`] is 1).
pub const STATIC_REST_PHASE: f32 = 0.5;
/// Load increments a nonlinear result's playback steps through per animation cycle.
pub const INCREMENT_STEPS_PER_CYCLE: f32 = 4.0;

/// `sin(2π i / 64)` for `i` in `0..=64` (the last entry closes the cycle), for harmonic mode-shape
/// animation without a transcendental call per frame.
pub const SIN_LUT: &[f32] = &[
    0.0,
    0.098_017_14,
    0.195_090_32,
    0.290_284_7,
    0.382_683_43,
    0.471_396_74,
    0.555_570_24,
    0.634_393_3,
    std::f32::consts::FRAC_1_SQRT_2,
    0.773_010_43,
    0.831_469_6,
    0.881_921_3,
    0.923_879_5,
    0.956_940_35,
    0.980_785_3,
    0.995_184_7,
    1.0,
    0.995_184_7,
    0.980_785_3,
    0.956_940_35,
    0.923_879_5,
    0.881_921_3,
    0.831_469_6,
    0.773_010_43,
    std::f32::consts::FRAC_1_SQRT_2,
    0.634_393_3,
    0.555_570_24,
    0.471_396_74,
    0.382_683_43,
    0.290_284_7,
    0.195_090_32,
    0.098_017_14,
    0.0,
    -0.098_017_14,
    -0.195_090_32,
    -0.290_284_7,
    -0.382_683_43,
    -0.471_396_74,
    -0.555_570_24,
    -0.634_393_3,
    -std::f32::consts::FRAC_1_SQRT_2,
    -0.773_010_43,
    -0.831_469_6,
    -0.881_921_3,
    -0.923_879_5,
    -0.956_940_35,
    -0.980_785_3,
    -0.995_184_7,
    -1.0,
    -0.995_184_7,
    -0.980_785_3,
    -0.956_940_35,
    -0.923_879_5,
    -0.881_921_3,
    -0.831_469_6,
    -0.773_010_43,
    -std::f32::consts::FRAC_1_SQRT_2,
    -0.634_393_3,
    -0.555_570_24,
    -0.471_396_74,
    -0.382_683_43,
    -0.290_284_7,
    -0.195_090_32,
    -0.098_017_14,
    0.0,
];

/// `sin(2π phase)` by piecewise-linear interpolation of [`SIN_LUT`] (64 segments; error < 0.0013).
/// Any finite phase wraps into `[0, 1)`; a non-finite one reads 0.
#[must_use]
pub fn lut_sin(phase: f32) -> f32 {
    if !phase.is_finite() {
        return 0.0;
    }
    let t = phase.rem_euclid(1.0) * 64.0;
    let i = (t.floor() as usize).min(63);
    let frac = (t - i as f32).clamp(0.0, 1.0);
    let a = SIN_LUT.get(i).copied().unwrap_or(0.0);
    let b = SIN_LUT.get(i + 1).copied().unwrap_or(0.0);
    a + (b - a) * frac
}

/// The load fraction at animation `phase` of a static or thermal stress result:
/// `0.5 (1 - cos 2π phase)`, 0 at phase 0, a half at a quarter, full load at a half (with
/// `cos p = sin(p + 90°)` from [`SIN_LUT`]).
#[must_use]
pub fn load_ramp(phase: f32) -> f32 {
    if !phase.is_finite() {
        return 1.0;
    }
    (0.5 * (1.0 - lut_sin(phase + 0.25))).clamp(0.0, 1.0)
}

pub use fx_engine_fea::HeadlineSafetyFactor;

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            selected_study_id: None,
            draft_study_name: panel::STATIC_STUDY_NAME.to_owned(),
            draft_body: String::new(),
            draft_material_idx: 0,
            draft_kind: StudyKind::Static,
            draft_bc_kind: 0,
            draft_bc: panel::bc_template(0),
            draft_load_kind: 0,
            draft_load: panel::load_template(0),
            draft_local_size_mm: 1.0,
            editing: None,
            setup_notice: None,
            focus_new_study: false,
            creating_study: false,
            show_overlay: true,
            quantity: ResultQuantity::VonMisesAvgMpa,
            deform_scale: 0.0,
            style: ContourStyle::Smooth,
            scale_mode: ScaleMode::Auto,
            custom_scale_limits: BTreeMap::new(),
            custom_scale_owner: None,
            drag_drafts: BTreeMap::new(),
            fatigue_drafts: BTreeMap::new(),
            custom_highlight: true,
            iso_clip: false,
            solid_threshold: overlay::DEFAULT_SOLID_THRESHOLD,
            palette_choice: PaletteChoice::Auto,
            show_isolines: true,
            user_show_ghost: true,
            show_vectors: false,
            show_streamlines: true,
            body_yields: BodyYields::default(),
            yields_key: None,
            legend_rect: None,
            show_wireframe: false,
            show_minmax_pins: true,
            streamline_phase: 0.0,
            show_glyphs: true,
            probe_mode: false,
            probe: None,
            section: SectionCut::default(),
            path_mode: false,
            path_start: None,
            path_end: None,
            path_samples: Vec::new(),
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
            last_export_path: None,
            pending_delete_study: None,
            solver_status: None,
            solver_check: None,
            export_cache_dir: None,
            export_jobs: Vec::new(),
            pending_export_completions: Vec::new(),
            active_mode_idx: 0,
            anim_playing: false,
            anim_phase: STATIC_REST_PHASE,
            anim_speed_hz: DEFAULT_ANIM_SPEED_HZ,
            anim_last_time: None,
            anim_was_reset: false,
            active_increment: None,
            increment_clock: 0.0,
            harmonic_vibrate: false,
            job: None,
            check_job: None,
            check_deferred: false,
            converge_job: None,
            command_job: None,
            hovered_tie_idx: None,
            hovered_contact_idx: None,
            tie_suggestions: Vec::new(),
            tie_suggestions_study: None,
            tie_suggest_error: None,
            suggest_job: None,
            sweep_param: String::new(),
            sweep_min: DEFAULT_SWEEP_MIN,
            sweep_max: DEFAULT_SWEEP_MAX,
            sweep_steps: DEFAULT_SWEEP_STEPS,
            sweep_job: None,
            sweep_report: None,
            sweep_report_fingerprint: None,
            sweep_stale_cache: None,
            sweep_error: None,
            sweep_progress: None,
            optimizer: OptimizerDraft::default(),
            optimize_job: None,
            optimize_report: None,
            optimize_report_fingerprint: None,
            optimize_stale_cache: None,
            optimize_error: None,
            optimize_progress: None,
        }
    }
}

impl State {
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.job.is_some() || self.converge_job.is_some() || self.command_job.is_some()
    }

    /// A 3-level mesh study is running.
    #[must_use]
    pub fn is_converging(&self) -> bool {
        self.converge_job.is_some() || self.command_job.as_ref().is_some_and(|j| j.converge)
    }

    /// Whether any background export is in flight.
    #[must_use]
    pub fn is_exporting(&self) -> bool {
        !self.export_jobs.is_empty()
    }

    /// Whether a background export of `kind` is in flight.
    #[must_use]
    pub fn is_exporting_kind(&self, kind: ExportKind) -> bool {
        self.export_jobs.iter().any(|j| j.kind == kind)
    }

    /// Short progress label for any running background export(s).
    #[must_use]
    pub fn export_progress_label(&self) -> Option<String> {
        match self.export_jobs.as_slice() {
            [] => None,
            [single] => Some(single.kind.progress_label().to_owned()),
            many => Some(format!("Exporting {} files…", many.len())),
        }
    }

    /// The file the export notice reports as saved, while that notice shows: Reveal and Open act
    /// on it. `None` once the notice is cleared or reports a failure.
    #[must_use]
    pub fn revealable_export(&self) -> Option<&std::path::Path> {
        if self.export_notice_is_error || self.last_export_notice.is_none() {
            return None;
        }
        self.last_export_path.as_deref()
    }

    /// Ask for a solver check now, off the window thread (the panel does on opening, and on Check
    /// Again); the result replaces the last one and `ctx` repaints when it is in.
    pub fn recheck_solver(&mut self, ctx: &egui::Context) {
        self.solver_check = Some(solver_status::SolverCheckJob::start(ctx));
    }

    /// Whether a solver check is running.
    #[must_use]
    pub fn is_checking_solver(&self) -> bool {
        self.solver_check.is_some()
    }

    /// Drain newly completed export outcomes for the host status bar / toast.
    pub fn take_export_completions(&mut self) -> Vec<ExportOutcome> {
        std::mem::take(&mut self.pending_export_completions)
    }

    fn record_export_outcome(&mut self, outcome: ExportOutcome) {
        self.export_notice_is_error = outcome.is_err();
        self.last_export_notice = Some(match &outcome {
            Ok(done) => done.notice(),
            Err(why) => why.clone(),
        });
        self.last_export_path = outcome.as_ref().ok().map(|done| done.path.clone());
        if self.pending_export_completions.len() >= MAX_CONCURRENT_EXPORTS {
            let _ = self.pending_export_completions.remove(0);
        }
        self.pending_export_completions.push(outcome);
    }

    fn start_export_task(&mut self, task: ExportTask) -> Result<(), String> {
        if self.export_jobs.len() >= MAX_CONCURRENT_EXPORTS {
            return Err("Too many exports are already running; wait for one to finish".to_owned());
        }
        self.export_jobs.push(FeaExportJob::start(task, self.last_seen_session_uid));
        self.last_export_notice = None;
        self.export_notice_is_error = false;
        self.bump_revision();
        Ok(())
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    fn start_export_task_with_hook(&mut self, task: ExportTask, before_work: impl FnOnce() + Send + 'static) -> Result<(), String> {
        if self.export_jobs.len() >= MAX_CONCURRENT_EXPORTS {
            return Err("Too many exports are already running; wait for one to finish".to_owned());
        }
        self.export_jobs.push(FeaExportJob::start_with_hook(task, self.last_seen_session_uid, before_work));
        self.last_export_notice = None;
        self.export_notice_is_error = false;
        self.bump_revision();
        Ok(())
    }

    /// A parametric design sweep is running.
    #[must_use]
    pub fn is_sweeping(&self) -> bool {
        self.sweep_job.is_some()
    }

    /// Cancel a running design sweep, returning `true` if one was running. The last finished
    /// report stays.
    pub fn cancel_sweep(&mut self) -> bool {
        self.sweep_progress = None;
        match self.sweep_job.take() {
            Some(job) => {
                job.cancel();
                self.bump_revision();
                true
            }
            None => false,
        }
    }

    /// Cancel any running sweep and forget its report and error (the design changed tab).
    fn clear_sweep(&mut self) {
        self.cancel_sweep();
        self.sweep_report = None;
        self.sweep_report_fingerprint = None;
        self.sweep_stale_cache = None;
        self.sweep_error = None;
    }

    /// A design optimization is running.
    #[must_use]
    pub fn is_optimizing(&self) -> bool {
        self.optimize_job.is_some()
    }

    /// Cancel a running design optimization, returning `true` if one was running. The last
    /// finished report stays.
    pub fn cancel_optimize(&mut self) -> bool {
        self.optimize_progress = None;
        match self.optimize_job.take() {
            Some(job) => {
                job.cancel();
                self.bump_revision();
                true
            }
            None => false,
        }
    }

    /// Cancel any running optimization and forget its report and error (the design changed tab).
    fn clear_optimize(&mut self) {
        self.cancel_optimize();
        self.optimize_report = None;
        self.optimize_report_fingerprint = None;
        self.optimize_stale_cache = None;
        self.optimize_error = None;
    }

    /// Launch the non-blocking design optimization `request`.
    pub fn start_optimize(&mut self, session: &Session, request: OptimizeRequest) {
        self.cancel_optimize();
        self.optimize_error = None;
        let total = request.max_evaluations.map_or(fx_fea_types::DEFAULT_OPTIMIZE_EVALS, |n| n as usize);
        let varied: Vec<&str> = request.variables.iter().map(|v| v.name.as_str()).collect();
        let fingerprint = design_study_fingerprint(session, &request.study_id, &varied);
        self.optimize_progress = Some(OptimizeProgress { done: 0, total, best_objective: None });
        self.optimize_job =
            Some(FeaOptimizeJob::start_with_fingerprint(session.doc.to_json(), request, session.doc_revision(), session.uid, Some(fingerprint)));
        self.bump_revision();
    }

    /// Launch the non-blocking design sweep of `study_id` over `values` of `parameter`.
    pub fn start_sweep(&mut self, session: &Session, study_id: &str, parameter: &str, values: Vec<f64>) {
        self.cancel_sweep();
        self.sweep_error = None;
        self.sweep_progress = Some((0, values.len()));
        let fingerprint = design_study_fingerprint(session, study_id, &[parameter]);
        let request = SweepRequest { study_id: study_id.to_owned(), parameter: parameter.to_owned(), values, ..SweepRequest::default() };
        self.sweep_job =
            Some(FeaSweepJob::start_with_fingerprint(session.doc.to_json(), request, session.doc_revision(), session.uid, Some(fingerprint)));
        self.bump_revision();
    }

    /// Store `report` together with a fingerprint captured from `session` right now.
    pub fn record_sweep_report(&mut self, session: &Session, report: SweepReport) {
        let fp = design_study_fingerprint(session, &report.study_id, &[report.parameter.as_str()]);
        self.sweep_report = Some(report);
        self.sweep_report_fingerprint = Some(fp);
        self.sweep_stale_cache = None;
        self.sweep_error = None;
        self.bump_revision();
    }

    /// Store `report` together with a fingerprint captured from `session` right now.
    pub fn record_optimize_report(&mut self, session: &Session, report: OptimizeReport) {
        let varied: Vec<&str> = report.variables.iter().map(|v| v.name.as_str()).collect();
        let fp = design_study_fingerprint(session, &report.study_id, &varied);
        self.optimize_report = Some(report);
        self.optimize_report_fingerprint = Some(fp);
        self.optimize_stale_cache = None;
        self.optimize_error = None;
        self.bump_revision();
    }

    /// Pure check: whether the stored sweep report's launch fingerprint differs from `session`'s
    /// current study inputs or non-varied model state (excluding the swept parameter expression).
    #[must_use]
    pub fn check_sweep_report_stale(&self, session: &Session) -> bool {
        let (Some(report), Some(saved_fp)) = (self.sweep_report.as_ref(), self.sweep_report_fingerprint.as_ref()) else {
            return false;
        };
        design_study_fingerprint(session, &report.study_id, &[report.parameter.as_str()]) != *saved_fp
    }

    /// Cached check (by session uid, doc revision, and study id) for [`Self::check_sweep_report_stale`].
    pub fn is_sweep_report_stale(&mut self, session: &Session) -> bool {
        let (Some(report), Some(saved_fp)) = (self.sweep_report.as_ref(), self.sweep_report_fingerprint.as_ref()) else {
            return false;
        };
        let key_uid = session.uid;
        let key_rev = session.doc_revision();
        if let Some((uid, rev, ref study_id, stale)) = self.sweep_stale_cache
            && uid == key_uid
            && rev == key_rev
            && *study_id == report.study_id
        {
            return stale;
        }
        let stale = design_study_fingerprint(session, &report.study_id, &[report.parameter.as_str()]) != *saved_fp;
        self.sweep_stale_cache = Some((key_uid, key_rev, report.study_id.clone(), stale));
        stale
    }

    /// Pure check: whether the stored optimization report's launch fingerprint differs from
    /// `session`'s current study inputs or non-varied model state (excluding driven parameters).
    #[must_use]
    pub fn check_optimize_report_stale(&self, session: &Session) -> bool {
        let (Some(report), Some(saved_fp)) = (self.optimize_report.as_ref(), self.optimize_report_fingerprint.as_ref()) else {
            return false;
        };
        let varied: Vec<&str> = report.variables.iter().map(|v| v.name.as_str()).collect();
        design_study_fingerprint(session, &report.study_id, &varied) != *saved_fp
    }

    /// Cached check (by session uid, doc revision, and study id) for
    /// [`Self::check_optimize_report_stale`].
    pub fn is_optimize_report_stale(&mut self, session: &Session) -> bool {
        let (Some(report), Some(saved_fp)) = (self.optimize_report.as_ref(), self.optimize_report_fingerprint.as_ref()) else {
            return false;
        };
        let key_uid = session.uid;
        let key_rev = session.doc_revision();
        if let Some((uid, rev, ref study_id, stale)) = self.optimize_stale_cache
            && uid == key_uid
            && rev == key_rev
            && *study_id == report.study_id
        {
            return stale;
        }
        let varied: Vec<&str> = report.variables.iter().map(|v| v.name.as_str()).collect();
        let stale = design_study_fingerprint(session, &report.study_id, &varied) != *saved_fp;
        self.optimize_stale_cache = Some((key_uid, key_rev, report.study_id.clone(), stale));
        stale
    }

    /// The mesh study of the results on screen, if one was run.
    #[must_use]
    pub fn current_convergence(&self) -> Option<&ConvergenceReport> {
        let study = self.result_study_id.as_deref()?;
        let result = self.last_result.as_ref()?;
        self.last_convergence.as_ref().filter(|c| {
            c.study_id == study
                && self.selected_study_id.as_deref() == Some(study)
                && c.levels.last().is_none_or(|level| level.solve_hash == result.staleness.solve_hash)
        })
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
        self.check_deferred = false;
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

    /// The results on screen are mode shapes: a modal solve (natural frequencies) or a linear
    /// buckling solve (load factors). Both share the mode table, switching and animation.
    #[must_use]
    pub fn is_mode_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_mode_solve)
    }

    /// The results on screen are a pure (steady) thermal solve: temperatures and heat flux, no
    /// stress or displacement.
    #[must_use]
    pub fn is_thermal_only_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_thermal_only_solve)
    }

    /// The results on screen carry thermal results (a thermal or thermal stress solve).
    #[must_use]
    pub fn has_thermal_result(&self) -> bool {
        self.last_result.as_ref().is_some_and(|r| r.summary.thermal.is_some())
    }

    /// The results on screen are a linear buckling solve.
    #[must_use]
    pub fn is_buckling_result(&self) -> bool {
        self.last_result.as_ref().is_some_and(|r| r.summary.buckling.is_some())
    }

    /// The results on screen are a nonlinear static solve (one frame per converged increment).
    #[must_use]
    pub fn is_nonlinear_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_nonlinear_solve)
    }

    /// The results on screen are a transient thermal solve (one frame per saved time).
    #[must_use]
    pub fn is_transient_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_transient_solve)
    }

    /// The results on screen are a harmonic frequency response solve (one frame per saved
    /// frequency of the sweep).
    #[must_use]
    pub fn is_harmonic_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_harmonic_solve)
    }

    /// The results on screen are a SIMP topology optimization (one density frame per iteration).
    #[must_use]
    pub fn is_topology_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_topology_solve)
    }

    /// The results on screen are an explicit dynamics drop test (one frame per output time).
    #[must_use]
    pub fn is_drop_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_drop_solve)
    }

    /// The results on screen are a random vibration (PSD) solve: frame 0 the 1σ (RMS) response,
    /// frame 1 the 3σ peak. Its frames are statistics, not a sequence: nothing plays them.
    #[must_use]
    pub fn is_psd_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_psd_solve)
    }

    /// The results on screen are a CFD airflow solve: velocity and pressure at the walls (and,
    /// with conjugate heat transfer, the solid's temperature), plus streamlines. Nothing moves.
    #[must_use]
    pub fn is_cfd_result(&self) -> bool {
        self.last_result.as_deref().is_some_and(is_cfd_solve)
    }

    /// The results on screen are a CFD result showing streamlines: Play glides their arrowheads
    /// downstream ([`State::streamline_phase`]).
    #[must_use]
    pub fn is_flowing_result(&self) -> bool {
        self.show_streamlines
            && self.last_result.as_ref().is_some_and(|r| is_cfd_solve(r) && r.summary.cfd.as_ref().is_some_and(|c| !c.streamlines.is_empty()))
    }

    /// Move the streamline arrowheads `cycles` of their spacing downstream (wrapping in `[0, 1)`)
    /// and redraw.
    pub fn advance_streamline_phase(&mut self, cycles: f32) {
        let step = if cycles.is_finite() { f64::from(cycles) } else { 0.0 };
        let next = self.streamline_phase + step;
        self.streamline_phase = if next.is_finite() { next.rem_euclid(1.0) } else { 0.0 };
        self.bump_revision();
    }

    /// Whether the ghost is drawn: the user's choice, hidden (not changed) on a CFD result, where
    /// nothing deforms.
    pub fn effective_show_ghost(&self) -> bool {
        self.user_show_ghost && !self.is_cfd_result()
    }

    /// The results on screen are a series of physical frames the scrubber steps through: a
    /// nonlinear solve's increments, a transient solve's times, a harmonic solve's frequencies,
    /// a topology optimization's iterations or a drop test's output times; also a random
    /// vibration solve's 1σ and 3σ frames, picked by their toggle (never played).
    #[must_use]
    pub fn is_frame_series_result(&self) -> bool {
        self.last_result.as_ref().is_some_and(|r| fx_engine_fea::export_vtu::is_frame_series_summary(&r.summary))
    }

    /// How many frames Play steps through (0 for none): every frame of a frame series but a
    /// random vibration solve's two statistics.
    #[must_use]
    pub fn playable_frame_count(&self) -> usize {
        if self.is_psd_result() { 0 } else { self.increment_frame_count() }
    }

    /// How many frames a frame-series result on screen carries (0 otherwise): converged
    /// increments, saved times or swept frequencies.
    #[must_use]
    pub fn increment_frame_count(&self) -> usize {
        if !self.is_frame_series_result() {
            return 0;
        }
        self.mode_frame_count()
    }

    /// The frame a frame-series result opens on: a harmonic solve's resonance peak, a drop
    /// test's peak stress, a random vibration solve's 3σ peak, else the last frame (the final
    /// increment, layout or end time).
    #[must_use]
    pub fn default_increment_idx(&self) -> usize {
        let last = self.increment_frame_count().saturating_sub(1);
        let Some(res) = self.last_result.as_ref() else { return last };
        let Some(sf) = res.surface_field.as_ref() else { return last };
        fx_engine_fea::export_vtu::default_frame_index(&res.summary, sf).min(last)
    }

    /// The frame shown of a frame-series result: the chosen one (clamped), else the default
    /// ([`Self::default_increment_idx`]).
    #[must_use]
    pub fn active_increment_idx(&self) -> usize {
        let last = self.increment_frame_count().saturating_sub(1);
        self.active_increment.map_or_else(|| self.default_increment_idx(), |i| i.min(last))
    }

    /// Show frame `idx` of the frame-series result on screen (the default frame stays the
    /// default: picking it stores `None`). A plastic strain, contact pressure, or heat-flux view
    /// that frame lacks keeps its chip but draws the fallback quantity with that fallback's own
    /// colour scale (never carrying wrong-unit custom limits across) and restores the prior
    /// custom limits when returning to a frame that has the field.
    pub fn set_active_increment(&mut self, idx: usize) {
        let frames = self.increment_frame_count();
        if frames == 0 {
            return;
        }
        let idx = idx.min(frames - 1);
        let next = if idx == self.default_increment_idx() { None } else { Some(idx) };
        if next == self.active_increment && self.cached_overlay.as_ref().is_some_and(|o| o.frame.idx == idx) {
            return;
        }
        self.capture_direct_custom_scale();
        self.active_increment = next;
        self.sync_scale_mode_for_drawn();
        self.rebuild_overlay();
    }

    /// The solid's volume field when the frame on screen is the state it holds (a static or CFD
    /// result, the final frame of a nonlinear, transient or topology one, or the proven stored
    /// peak-stress frame of a drop test) and the overlay plots a field: the section plane then
    /// fills its cut with caps. Mode shapes, harmonic responses, random vibration statistics and
    /// ambiguous drop-test peaks return `None`.
    #[must_use]
    pub fn section_cap_field(&self) -> Option<&fx_fea_types::WireVolumeField> {
        let res = self.last_result.as_ref()?;
        let volume = res.volume_field.as_deref()?;
        let surface = res.surface_field.as_ref()?;
        if !self.cached_overlay.as_ref().is_some_and(|o| o.field_available) {
            return None;
        }
        let target = fx_engine_fea::export_vtu::volume_field_frame(&res.summary, surface)?;
        (self.active_frame().idx == target).then_some(volume)
    }

    /// A drop frame is a sample, even if the event peaks are time and mesh resolved.
    /// For other studies keep diagnostic fields only while strength coverage is complete.
    fn allows_strength_fields(&self) -> bool {
        self.last_result.as_ref().is_some_and(|r| {
            r.summary.drop_test.is_none()
                && matches!(
                    fx_engine_fea::safety_assessment(&r.summary, self.current_convergence()).status,
                    fx_fea_types::SafetyStatus::Converged | fx_fea_types::SafetyStatus::Diagnostic
                )
        })
    }

    fn diagnostic_legend(&self, quantity: ResultQuantity) -> bool {
        (quantity == ResultQuantity::SafetyFactor || quantity.is_fatigue() || quantity.is_stress())
            && self.last_result.as_ref().is_some_and(|r| {
                // A mesh can establish the static margin while the other end of the
                // cycle is suspect. Cached fields can also outlive a withheld verdict.
                let unchecked_cycle = quantity.is_fatigue() && r.summary.fatigue.as_ref().and_then(|f| f.cycle).is_none_or(|c| c.diagnostic());
                r.summary.drop_test.is_some()
                    || unchecked_cycle
                    || fx_engine_fea::safety_assessment(&r.summary, self.current_convergence()).status != fx_fea_types::SafetyStatus::Converged
            })
    }

    /// The quantity actually drawn: the chosen one, or von Mises when it is a nonlinear or
    /// fatigue quantity the shown frame does not carry (the temperature for a heat flux a
    /// transient frame does not carry).
    #[must_use]
    pub fn drawn_quantity(&self) -> ResultQuantity {
        if (self.quantity == ResultQuantity::SafetyFactor || self.quantity.is_fatigue()) && !self.allows_strength_fields() {
            return ResultQuantity::VonMisesAvgMpa;
        }
        let fallback = if self.quantity.is_cfd() {
            ResultQuantity::Velocity
        } else if self.quantity.is_field_gated() {
            ResultQuantity::VonMisesAvgMpa
        } else if self.quantity.is_thermal() && self.is_transient_result() {
            // A transient solve writes the heat flux on its final time only.
            ResultQuantity::TemperatureC
        } else {
            return self.quantity;
        };
        let frame = self.active_frame();
        let present =
            self.last_result.as_ref().and_then(|r| r.surface_field.as_ref()).is_some_and(|sf| overlay::quantity_available(sf, frame, self.quantity));
        if present { self.quantity } else { fallback }
    }

    /// The drop test history point the shown frame stands for (surface frame `k` is history
    /// point `k`).
    #[must_use]
    pub fn active_drop_history_index(&self) -> Option<usize> {
        let drop = self.last_result.as_ref()?.summary.drop_test.as_ref()?;
        let idx = self.active_increment_idx();
        (idx < drop.history.len()).then_some(idx)
    }

    /// The history point the shown increment frame of a nonlinear result stands for.
    #[must_use]
    pub fn active_history_index(&self) -> Option<usize> {
        let res = self.last_result.as_ref()?;
        let history = &res.summary.nonlinear.as_ref()?.history;
        history_index_of_frame(res.surface_field.as_ref()?, history, self.active_increment_idx())
    }

    /// How many mode-shape frames the results on screen carry (0 for a tension-only buckling solve).
    #[must_use]
    pub fn mode_frame_count(&self) -> usize {
        self.last_result.as_ref().and_then(|r| r.surface_field.as_ref()).map_or(0, |sf| sf.frames.len())
    }

    /// The frame drawn: the active mode of a mode result (clamped to its frames), else frame 0.
    #[must_use]
    pub fn active_frame(&self) -> FrameSel {
        if self.is_frame_series_result() {
            return FrameSel::increment(self.active_increment_idx());
        }
        if !self.is_mode_result() {
            return FrameSel::STATIC;
        }
        let frames = self.last_result.as_ref().and_then(|r| r.surface_field.as_ref()).map_or(0, |sf| sf.frames.len());
        FrameSel::mode(self.active_mode_idx.min(frames.saturating_sub(1)))
    }

    /// The deformation drawn now: a mode result (or a vibrating harmonic one) swings
    /// `deform_scale` by `sin(2π phase)`, a static or thermal stress result ramps it by
    /// [`load_ramp`]; a pure thermal result has none.
    #[must_use]
    pub fn display_deform_scale(&self) -> f32 {
        if self.is_mode_result() || (self.harmonic_vibrate && self.is_harmonic_result()) {
            self.deform_scale * lut_sin(self.anim_phase)
        } else if self.is_load_ramp_result() {
            self.deform_scale * load_ramp(self.anim_phase)
        } else {
            self.deform_scale
        }
    }

    /// The results on screen ramp their load when animated: a static or thermal stress solve (a
    /// frame-series solve steps through its real frames instead).
    #[must_use]
    pub fn is_load_ramp_result(&self) -> bool {
        self.last_result.is_some()
            && !self.is_mode_result()
            && !self.is_thermal_only_result()
            && !self.is_frame_series_result()
            && !self.is_cfd_result()
    }

    /// The animation applies to the results on screen (mode shapes, a load ramp, a frame
    /// series, or a harmonic response shape vibrating).
    #[must_use]
    pub fn is_animatable_result(&self) -> bool {
        (self.is_mode_result() && self.mode_frame_count() > 0)
            || self.is_load_ramp_result()
            || self.playable_frame_count() > 1
            || (self.harmonic_vibrate && self.is_harmonic_result() && self.mode_frame_count() > 0)
    }

    /// The automatic deformation scale of the results on screen's current frame.
    #[must_use]
    pub fn auto_deform_scale_now(&self) -> f32 {
        if self.is_cfd_result() {
            // The solid does not deform in a CFD solve.
            return 0.0;
        }
        let Some(sf) = self.last_result.as_ref().and_then(|r| r.surface_field.as_ref()) else {
            return 1.0;
        };
        if self.is_nonlinear_result() {
            // One scale for every increment (the final, largest one), so the shape grows as it loads.
            return overlay::auto_deform_scale_physical(sf, self.increment_frame_count().saturating_sub(1));
        }
        if self.is_harmonic_result() {
            // One scale for every frequency (the resonance peak's), so the response grows towards it.
            return overlay::auto_deform_scale_physical(sf, self.default_increment_idx());
        }
        if self.is_drop_result() {
            // A drop test moves the whole part: true scale shows the fall and the squash as they are.
            return DROP_DEFORM_SCALE;
        }
        if self.is_psd_result() {
            // One scale for both statistics (the 3σ peak's), so 1σ shows a third of it.
            return overlay::auto_deform_scale_physical(sf, self.default_increment_idx());
        }
        auto_deform_scale(sf)
    }

    /// The palette drawn for the current quantity.
    #[must_use]
    pub fn palette(&self) -> solidcraft_viewport::ScalarPalette {
        self.palette_choice.resolve(self.drawn_quantity())
    }

    /// Subtle fallback note shown in the panel when the active frame lacks the requested quantity
    /// and temporarily renders a fallback quantity (e.g. Heat Flux -> Temperature, Plastic Strain
    /// -> von Mises). `None` when the requested quantity is drawn directly.
    #[must_use]
    pub fn quantity_fallback_note(&self) -> Option<String> {
        self.last_result.as_ref()?;
        let requested = self.quantity;
        let drawn = self.drawn_quantity();
        if requested == drawn {
            return None;
        }
        let is_mode = self.active_frame().is_mode;
        Some(format!("Showing {} — {} unavailable on this frame", drawn.short_label_for(is_mode), requested.short_label_for(is_mode)))
    }

    /// Record any direct mutation to `self.scale_mode` under the previously rendered quantity
    /// before switching frames or quantities.
    fn capture_direct_custom_scale(&mut self) {
        let prev_q = self.cached_overlay.as_ref().map_or_else(|| self.drawn_quantity(), |o| o.quantity);
        match self.scale_mode {
            ScaleMode::Custom { low, high } if low.is_finite() && high.is_finite() => {
                let owner = self.custom_scale_owner.unwrap_or(prev_q);
                self.custom_scale_limits.insert(owner, (low, high));
                self.custom_scale_owner = Some(owner);
            }
            _ => {
                if let Some(owner) = self.custom_scale_owner.take() {
                    self.custom_scale_limits.remove(&owner);
                }
            }
        }
    }

    /// Synchronise `self.scale_mode` and `self.custom_scale_owner` to the effective rendered
    /// quantity of the current frame.
    fn sync_scale_mode_for_drawn(&mut self) {
        let drawn = self.drawn_quantity();
        if let Some(&(low, high)) = self.custom_scale_limits.get(&drawn) {
            self.scale_mode = ScaleMode::Custom { low, high };
            self.custom_scale_owner = Some(drawn);
        } else if matches!(self.scale_mode, ScaleMode::Custom { .. }) {
            self.scale_mode = ScaleMode::Auto;
            self.custom_scale_owner = None;
        } else {
            self.custom_scale_owner = None;
        }
    }

    /// Clear all stored per-quantity custom limits and reset the scale mode to Auto.
    fn reset_custom_scales(&mut self) {
        self.custom_scale_limits.clear();
        self.custom_scale_owner = None;
        self.scale_mode = ScaleMode::Auto;
    }

    /// Set custom colour scale limits `(low, high)` for the currently rendered quantity.
    pub fn set_custom_scale(&mut self, low: f32, high: f32) {
        self.set_custom_scale_for(self.drawn_quantity(), low, high);
    }

    /// Set custom colour scale limits `(low, high)` keyed to `rendered`.
    pub fn set_custom_scale_for(&mut self, rendered: ResultQuantity, low: f32, high: f32) {
        if !low.is_finite() || !high.is_finite() {
            return;
        }
        self.custom_scale_limits.insert(rendered, (low, high));
        if rendered == self.drawn_quantity() {
            self.scale_mode = ScaleMode::Custom { low, high };
            self.custom_scale_owner = Some(rendered);
        }
        self.bump_revision();
    }

    /// Apply scale `mode` for `rendered`: stores custom limits under `rendered`, or removes
    /// `rendered`'s custom limits when switching back to a non-custom mode.
    pub fn set_scale_mode_for(&mut self, rendered: ResultQuantity, mode: ScaleMode) {
        match mode {
            ScaleMode::Custom { low, high } => self.set_custom_scale_for(rendered, low, high),
            other => {
                self.custom_scale_limits.remove(&rendered);
                if self.custom_scale_owner == Some(rendered) {
                    self.custom_scale_owner = None;
                }
                self.scale_mode = other;
                self.bump_revision();
            }
        }
    }

    /// The effective [`ScaleMode`] for `rendered`: applies custom limits ONLY if stored for
    /// `rendered` (auto-scaling when none exist for `rendered`).
    #[must_use]
    pub fn effective_scale_mode(&self, rendered: ResultQuantity) -> ScaleMode {
        if self.custom_scale_owner == Some(rendered) {
            return self.scale_mode;
        }
        if let Some(&(low, high)) = self.custom_scale_limits.get(&rendered) {
            return ScaleMode::Custom { low, high };
        }
        if matches!(self.scale_mode, ScaleMode::Custom { .. }) {
            let direct_matches = self.custom_scale_owner.is_none()
                && self.cached_overlay.as_ref().is_none_or(|o| o.quantity == rendered)
                && rendered == self.quantity
                && rendered == self.drawn_quantity();
            if direct_matches {
                return self.scale_mode;
            }
            return ScaleMode::Auto;
        }
        self.scale_mode
    }

    /// The scale choices the panel holds for the currently rendered quantity.
    #[must_use]
    pub fn scale_settings(&self) -> ScaleSettings {
        let drawn = self.drawn_quantity();
        let mode = self.effective_scale_mode(drawn);
        ScaleSettings {
            mode,
            custom_quantity: matches!(mode, ScaleMode::Custom { .. }).then_some(drawn),
            iso_clip: self.iso_clip,
            custom_highlight: self.custom_highlight,
            solid_threshold: Some(self.solid_threshold),
        }
    }

    /// The colour scale in effect for the overlay on screen.
    #[must_use]
    pub fn resolved_scale(&self) -> Option<ResolvedScale> {
        let overlay = self.cached_overlay.as_ref()?;
        let mode = self.effective_scale_mode(overlay.quantity);
        let settings = ScaleSettings {
            mode,
            custom_quantity: matches!(mode, ScaleMode::Custom { .. }).then_some(overlay.quantity),
            iso_clip: self.iso_clip,
            custom_highlight: self.custom_highlight,
            solid_threshold: Some(self.solid_threshold),
        };
        Some(resolve_scale(overlay, self.palette(), settings, self.body_yields.min_mpa()))
    }

    /// Plot `quantity` (a typed Custom range does not carry over to another quantity; each
    /// rendered quantity keeps its own custom limits).
    pub fn set_quantity(&mut self, quantity: ResultQuantity) {
        if self.quantity == quantity {
            return;
        }
        self.capture_direct_custom_scale();
        self.quantity = quantity;
        self.sync_scale_mode_for_drawn();
        self.rebuild_overlay();
    }

    /// Show mode `idx` of the mode result on screen (rescaled to its own shape).
    pub fn set_active_mode(&mut self, idx: usize) {
        if !self.is_mode_result() {
            return;
        }
        let frames = self.mode_frame_count();
        if frames == 0 {
            // A buckling solve with no positive mode has no shape to show.
            return;
        }
        let idx = idx.min(frames.saturating_sub(1));
        if idx == self.active_mode_idx && self.cached_overlay.as_ref().is_some_and(|o| o.frame.idx == idx) {
            return;
        }
        self.active_mode_idx = idx;
        if let Some(sf) = self.last_result.as_ref().and_then(|r| r.surface_field.as_ref()) {
            self.deform_scale = auto_deform_scale_for_frame(sf, idx);
        }
        self.rebuild_overlay();
    }

    /// Play or pause the mode-shape animation.
    pub fn set_anim_playing(&mut self, playing: bool) {
        self.anim_playing = playing;
        self.anim_last_time = None;
        self.bump_revision();
    }

    /// Set the animation phase (wrapped into `[0, 1)`) and redraw: the phase slider, also paused.
    pub fn set_anim_phase(&mut self, phase: f32) {
        self.anim_phase = if phase.is_finite() { phase.rem_euclid(1.0) } else { 0.0 };
        if self.is_mode_result() || self.is_load_ramp_result() || (self.harmonic_vibrate && self.is_harmonic_result()) {
            self.rebuild_overlay();
        }
    }

    /// Switch a harmonic result's Play between swinging the shown frequency's response shape
    /// (`vibrate`, starting at its peak deflection) and stepping through the sweep.
    pub fn set_harmonic_vibrate(&mut self, vibrate: bool) {
        if self.harmonic_vibrate == vibrate {
            return;
        }
        self.harmonic_vibrate = vibrate;
        self.anim_phase = PEAK_PHASE;
        self.increment_clock = 0.0;
        self.anim_last_time = None;
        if self.is_harmonic_result() {
            self.rebuild_overlay();
        }
    }

    /// Stop the animation and show mode 1 at rest, or a static result at full load (results
    /// changed identity).
    fn reset_animation(&mut self) {
        self.anim_playing = false;
        self.active_mode_idx = 0;
        self.active_increment = None;
        self.increment_clock = 0.0;
        self.harmonic_vibrate = false;
        self.anim_phase = if self.is_mode_result() { 0.0 } else { STATIC_REST_PHASE };
        self.anim_last_time = None;
        self.anim_was_reset = true;
    }

    /// Display defaults for `completed` about to become the results on screen. A mode result
    /// (modal or buckling) shows mode 1 at its peak, paused, as its amplitude; with `fresh` (a new
    /// solve) this always happens, else only when the study or the analysis kind changed or the
    /// animation was reset.
    fn adopt_display_defaults(&mut self, completed: &CompletedSolve, fresh: bool) {
        let same_study = self.last_result.as_ref().is_some_and(|r| r.study_id == completed.study_id);
        if !same_study {
            self.reset_custom_scales();
        }
        let indexed = self.cached_overlay.is_some()
            || self.probe.is_some()
            || self.path_start.is_some()
            || self.path_end.is_some()
            || !self.path_samples.is_empty();
        if indexed && self.last_result.as_ref().is_none_or(|prior| !same_study || !same_indexed_surface(prior, completed)) {
            self.probe = None;
            self.clear_path();
            self.cached_overlay = None;
        }
        let was_modal = self.is_mode_result();
        let was_thermal_only = self.is_thermal_only_result();
        let kind_changed = self.is_buckling_result() != completed.summary.buckling.is_some();
        let was_cfd = self.is_cfd_result();
        if is_cfd_solve(completed) {
            // A CFD result opens on the airflow speed, undeformed, with no ghost (nothing moves)
            // and nothing to animate; velocity, pressure and temperature stay switchable.
            let keeps = matches!(self.quantity, ResultQuantity::Velocity | ResultQuantity::Pressure | ResultQuantity::TemperatureC);
            if !was_cfd || !same_study || !keeps {
                self.quantity = ResultQuantity::Velocity;
                self.reset_custom_scales();
            }
            if fresh || !same_study || !was_cfd || self.anim_was_reset {
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.harmonic_vibrate = false;
                self.anim_phase = STATIC_REST_PHASE;
            }
            self.deform_scale = 0.0;
            self.iso_clip = false;
            return;
        }
        if was_cfd {
            // The ghost was hidden (not switched off) for the airflow, so the user's choice returns.
            if self.quantity.is_cfd() {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
        }
        let Some(sf) = completed.surface_field.as_ref() else {
            if !same_study {
                self.deform_scale = 0.0;
            }
            return;
        };
        let was_nonlinear = self.is_nonlinear_result();
        let (was_transient, was_harmonic) = (self.is_transient_result(), self.is_harmonic_result());
        let was_topology = self.is_topology_result();
        let (was_drop, was_psd) = (self.is_drop_result(), self.is_psd_result());
        let was_series = was_nonlinear || was_transient || was_harmonic || was_topology || was_drop || was_psd;
        if is_topology_solve(completed) {
            // A topology result opens on its final layout, paused, coloured by density with
            // Isolate on (only the material past the solid threshold keeps its colour), undeformed.
            if fresh || !same_study || !was_topology || self.anim_was_reset {
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.harmonic_vibrate = false;
                self.anim_phase = STATIC_REST_PHASE;
            }
            if !was_topology || !same_study {
                self.quantity = ResultQuantity::Density;
                self.reset_custom_scales();
                self.iso_clip = true;
            }
            self.deform_scale = 0.0;
            return;
        }
        if was_topology {
            // Isolate was the topology view's: other results open whole.
            self.iso_clip = false;
            if self.quantity.is_topology() {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
        }
        if is_transient_solve(completed) {
            // A transient result opens on its end time, paused, coloured by temperature (the
            // part does not move).
            if fresh || !same_study || !was_transient || self.anim_was_reset {
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.harmonic_vibrate = false;
                self.anim_phase = STATIC_REST_PHASE;
            }
            if !was_transient || !self.quantity.is_thermal() {
                self.quantity = ResultQuantity::TemperatureC;
                self.reset_custom_scales();
            }
            self.deform_scale = 0.0;
            return;
        }
        if is_harmonic_solve(completed) {
            // A harmonic result opens on its resonance peak, paused, showing the response
            // amplitude over the undeformed ghost.
            if fresh || !same_study || !was_harmonic || self.anim_was_reset {
                let peak = fx_engine_fea::export_vtu::default_frame_index(&completed.summary, sf);
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.harmonic_vibrate = false;
                self.anim_phase = PEAK_PHASE;
                self.deform_scale = overlay::auto_deform_scale_physical(sf, peak);
                self.user_show_ghost = true;
            }
            if !was_harmonic || !self.quantity.is_displacement() {
                self.quantity = ResultQuantity::DisplacementMagMm;
                self.reset_custom_scales();
            }
            return;
        }
        if is_drop_solve(completed) || is_psd_solve(completed) {
            // A drop test opens on its peak stress frame at true scale, a random vibration solve
            // on its 3σ peak (both paused), coloured by von Mises stress.
            let drop = is_drop_solve(completed);
            let was_same_kind = if drop { was_drop } else { was_psd };
            if fresh || !same_study || !was_same_kind || self.anim_was_reset {
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.harmonic_vibrate = false;
                self.anim_phase = STATIC_REST_PHASE;
                self.deform_scale = if drop {
                    DROP_DEFORM_SCALE
                } else {
                    overlay::auto_deform_scale_physical(sf, fx_engine_fea::export_vtu::default_frame_index(&completed.summary, sf))
                };
            }
            let quantity_gone = self.quantity.is_thermal()
                || self.quantity.is_topology()
                || (self.quantity.is_field_gated()
                    && !(0..sf.frames.len()).any(|k| overlay::quantity_available(sf, FrameSel::increment(k), self.quantity)));
            if was_modal || was_harmonic || quantity_gone || (!same_study && !was_same_kind) {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
            return;
        }
        if is_nonlinear_solve(completed) {
            // A nonlinear result opens on its final converged increment, paused.
            let quantity_gone = self.quantity.is_thermal()
                || (self.quantity.is_field_gated()
                    && !overlay::quantity_available(sf, FrameSel::increment(sf.frames.len().saturating_sub(1)), self.quantity));
            if fresh || !same_study || !was_nonlinear || self.anim_was_reset {
                self.active_increment = None;
                self.increment_clock = 0.0;
                self.anim_playing = false;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.anim_phase = STATIC_REST_PHASE;
                self.deform_scale = overlay::auto_deform_scale_physical(sf, fx_engine_fea::export_vtu::default_frame_index(&completed.summary, sf));
            }
            if was_modal || quantity_gone || (!same_study && !was_nonlinear) {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
            return;
        }
        if is_mode_solve(completed) {
            if fresh || !same_study || !was_modal || kind_changed || self.anim_was_reset {
                self.quantity = ResultQuantity::DisplacementMagMm;
                self.active_mode_idx = 0;
                self.deform_scale = auto_deform_scale_for_frame(sf, 0);
                self.anim_playing = false;
                self.anim_phase = PEAK_PHASE;
                self.anim_last_time = None;
                self.anim_was_reset = false;
                self.reset_custom_scales();
            }
        } else if is_thermal_only_solve(completed) {
            // Temperatures do not move the part: no deformation, and a thermal field to show.
            if !same_study || was_modal || !was_thermal_only || !self.quantity.is_thermal() {
                self.quantity = ResultQuantity::TemperatureC;
                self.reset_custom_scales();
            }
            self.deform_scale = 0.0;
            if !same_study || was_modal || was_series {
                self.reset_animation();
            }
        } else {
            let thermal_gone = self.quantity.is_thermal() && completed.summary.thermal.is_none();
            let nonlinear_gone =
                self.quantity.is_nonlinear() || (self.quantity.is_fatigue() && !overlay::quantity_available(sf, FrameSel::STATIC, self.quantity));
            if nonlinear_gone {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
            if !same_study || was_modal || was_thermal_only || was_series {
                self.deform_scale = auto_deform_scale(sf);
                if was_modal || was_thermal_only || was_harmonic {
                    self.quantity = ResultQuantity::VonMisesAvgMpa;
                    self.reset_custom_scales();
                }
                self.reset_animation();
                // A static result rests at full load (the reset ran for the previous kind).
                self.anim_phase = STATIC_REST_PHASE;
            }
            if thermal_gone {
                self.quantity = ResultQuantity::VonMisesAvgMpa;
                self.reset_custom_scales();
            }
        }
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

    /// Launch a non-blocking background solve on `study` (a cached result is reused).
    pub fn start_job(&mut self, session: &Session, study: FeaStudy) {
        self.start_job_with(session, study, false);
    }

    /// Launch a non-blocking background solve on `study`; with `bypass_cache` (the panel's
    /// Re-solve) the worker meshes and solves again even when a cached result matches.
    pub fn start_job_with(&mut self, session: &Session, study: FeaStudy, bypass_cache: bool) {
        self.cancel_job();
        self.check_job = None;
        self.check_deferred = false;
        self.active_progress = None;
        self.selected_study_id = Some(study.id.clone());
        self.last_seen_session_uid = Some(session.uid);
        self.last_seen_doc_revision = Some(session.doc_revision());
        self.last_seen_study_id = self.selected_study_id.clone();
        let doc_json = session.doc.to_json();
        self.job = Some(FeaSolveJob::start_for_revision(
            doc_json,
            study,
            session.doc_revision(),
            session.uid,
            fx_engine_fea::default_exchange_tolerance(),
            None,
            None,
            bypass_cache,
        ));
    }

    /// Cancel an active solve job, returning `true` if one was running.
    pub fn cancel_job(&mut self) -> bool {
        self.active_progress = None;
        let commanded = self.command_job.take().is_some_and(|j| fx_engine_fea::jobs::cancel(Some(&j.job_id)).is_some_and(|c| c.2));
        let converging = self.cancel_converge() || commanded;
        if let Some(job) = self.job.take() {
            job.cancel();
            true
        } else {
            converging
        }
    }

    /// Clear all cached results and identity stamps (used on session switch).
    fn clear_results(&mut self) {
        self.check_deferred = false;
        // Rewind while the cleared result's kind still decides the rest phase.
        self.reset_animation();
        self.last_result = None;
        self.cached_overlay = None;
        self.probe = None;
        self.clear_path();
        self.result_session_uid = None;
        self.result_doc_revision = None;
        self.result_study_id = None;
        self.status = ResultStatus::Empty;
        self.clear_trust();
        self.bump_revision();
    }

    /// Spawn a background `FeaCheckJob` for `study` at `(session.uid, session.doc_revision())`.
    /// Drop the tie suggestions (and any running suggestion job).
    pub fn clear_tie_suggestions(&mut self) {
        let had = !self.tie_suggestions.is_empty() || self.suggest_job.is_some() || self.tie_suggest_error.is_some();
        self.tie_suggestions.clear();
        self.tie_suggestions_study = None;
        self.tie_suggest_error = None;
        self.suggest_job = None;
        if had {
            self.bump_revision();
        }
    }

    /// Whether a Suggest Ties run is in flight.
    #[must_use]
    pub fn is_suggesting(&self) -> bool {
        self.suggest_job.is_some()
    }

    /// Start Suggest Ties for `study` off the window thread (`tolerance_m`: the largest gap).
    pub fn start_suggest_job(&mut self, session: &Session, study: FeaStudy, tolerance_m: f64) {
        self.tie_suggestions.clear();
        self.tie_suggest_error = None;
        self.tie_suggestions_study = Some(study.id.clone());
        let doc_json = session.doc.to_json();
        self.suggest_job = Some(FeaSuggestJob::start(
            doc_json,
            study,
            session.doc_revision(),
            session.uid,
            fx_engine_fea::default_exchange_tolerance(),
            tolerance_m,
            None,
            None,
        ));
        self.bump_revision();
    }

    fn start_check_job(&mut self, session: &Session, study: FeaStudy) {
        self.check_deferred = false;
        let doc_json = session.doc.to_json();
        self.check_job = Some(CheckJobHandle::from_real(FeaCheckJob::start(
            doc_json,
            study,
            session.doc_revision(),
            session.uid,
            fx_engine_fea::default_exchange_tolerance(),
            None,
            None,
        )));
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
            self.clear_path();
            self.bump_revision();
            return;
        };
        let Some(sf) = &res.surface_field else {
            self.cached_overlay = None;
            self.probe = None;
            self.clear_path();
            self.bump_revision();
            return;
        };
        let prev = self.cached_overlay.as_deref();
        let request = OverlayRequest {
            frame: self.active_frame(),
            quantity: self.drawn_quantity(),
            deform_scale: self.display_deform_scale(),
            yields: &self.body_yields,
        };
        let overlay = build_overlay_with(result_bodies(res), sf, request, prev.map(|o| o.normals.as_slice()), prev);
        self.cached_overlay = Some(Arc::new(overlay));
        refresh_probe(self);
        self.resample_path();
        self.bump_revision();
    }

    /// Drop the view state that belongs to one document (on a design-tab switch): the section
    /// plane, the probe and path pickers, and the hovered setup rows. The next document starts
    /// uncut, so an old plane never clips its geometry.
    fn reset_document_view(&mut self) {
        self.set_section(SectionCut::default());
        self.probe_mode = false;
        self.path_mode = false;
        self.probe = None;
        self.clear_path();
        self.hovered_bc_idx = None;
        self.hovered_load_idx = None;
        self.glyphs = None;
        self.glyph_key = None;
        self.reset_custom_scales();
        self.drag_drafts.clear();
        self.fatigue_drafts.clear();
        self.bump_revision();
    }

    /// Cut the results open with `cut` (a changed plane redraws the scene).
    pub fn set_section(&mut self, cut: SectionCut) {
        if self.section != cut {
            self.section = cut;
            self.bump_revision();
        }
    }

    /// Turn the path picker on or off (it turns the probe off: one click does one thing).
    pub fn set_path_mode(&mut self, on: bool) {
        self.path_mode = on;
        if on {
            self.probe_mode = false;
        }
        self.bump_revision();
    }

    /// Turn the probe on or off (it turns the path picker off).
    pub fn set_probe_mode(&mut self, on: bool) {
        self.probe_mode = on;
        if on {
            self.path_mode = false;
        }
        self.bump_revision();
    }

    /// Pick surface node `vertex` for the path: point A first, then point B (which samples the
    /// path); a third pick starts a new path at A.
    pub fn pick_path_point(&mut self, vertex: u32) {
        match (self.path_start, self.path_end) {
            (Some(_), None) => self.path_end = Some(vertex),
            _ => {
                self.path_start = Some(vertex);
                self.path_end = None;
            }
        }
        self.resample_path();
        self.bump_revision();
    }

    /// Forget the path and its samples.
    pub fn clear_path(&mut self) {
        let had = self.path_start.is_some() || self.path_end.is_some() || !self.path_samples.is_empty();
        self.path_start = None;
        self.path_end = None;
        self.path_samples.clear();
        if had {
            self.bump_revision();
        }
    }

    /// Re-read the path's samples from the overlay on screen (another field, frame or scale);
    /// a path whose nodes the overlay does not have is dropped.
    pub fn resample_path(&mut self) {
        let Some(overlay) = self.cached_overlay.as_ref() else {
            self.path_samples.clear();
            return;
        };
        let in_range = |v: Option<u32>| v.is_none_or(|v| (v as usize) < overlay.positions_mm.len());
        if !in_range(self.path_start) || !in_range(self.path_end) {
            self.path_start = None;
            self.path_end = None;
            self.path_samples.clear();
            return;
        }
        self.path_samples = match (self.path_start, self.path_end) {
            (Some(a), Some(b)) => sample_path(overlay, a, b),
            _ => Vec::new(),
        };
    }

    /// Whether glyphs are wanted now: the panel is open, or results are on screen.
    fn glyphs_wanted(&self) -> bool {
        self.show_glyphs && (self.open || self.is_overlay_valid())
    }

    /// Whether the host must supply a viewport projection to [`show`] this frame.
    #[must_use]
    pub fn wants_projection(&self) -> bool {
        self.is_overlay_valid() && (self.show_minmax_pins || self.probe_mode || self.probe.is_some() || self.path_mode || self.path_start.is_some())
    }

    /// Whether `body_yields` has been synchronised from the session for the current result.
    pub(crate) fn has_synced_yields(&self) -> bool {
        self.yields_key.is_some()
    }

    /// Re-read the result bodies' yield strengths when the session, revision or study changed;
    /// a changed safety factor is redrawn and any standing probe is refreshed.
    pub(crate) fn refresh_yields(&mut self, session: &Session) {
        let Some(res) = self.last_result.as_ref() else {
            self.yields_key = None;
            if self.body_yields != BodyYields::default() {
                self.body_yields = BodyYields::default();
            }
            return;
        };
        let key = (session.uid, session.doc_revision(), res.study_id.clone());
        if self.yields_key.as_ref() == Some(&key) {
            return;
        }
        let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == res.study_id);
        let yields = study.map(|s| body_yields_for(session, &s, res)).unwrap_or_default();
        let was_unsynced = self.yields_key.is_none();
        self.yields_key = Some(key);
        if yields != self.body_yields {
            self.body_yields = yields;
            // The safety factor's values change; the yield-capped scale reads the yields live.
            if self.quantity == ResultQuantity::SafetyFactor {
                self.rebuild_overlay();
            } else {
                refresh_probe(self);
                self.bump_revision();
            }
        } else if was_unsynced && self.probe.is_some() {
            refresh_probe(self);
        }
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
            hovered: Hovered { bc: self.hovered_bc_idx, load: self.hovered_load_idx, tie: self.hovered_tie_idx, contact: self.hovered_contact_idx },
        };
        if self.glyph_key.as_ref() == Some(&key) {
            return;
        }
        let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == key.study_id);
        self.glyphs = match (study, session.world_state()) {
            (Some(study), Ok(world)) => {
                let names = study_body_world_names(session, &study);
                build_from_world(&world, &names, &study, key.hovered)
            }
            _ => None,
        };
        self.glyph_key = Some(key);
        self.bump_revision();
    }
}

/// MPa from Pa, when positive and finite.
fn yield_mpa(yield_pa: Option<f64>) -> Option<f32> {
    yield_pa.filter(|y| y.is_finite() && *y > 0.0).map(|y| (y * 1e-6) as f32)
}

/// The yield strengths `res`'s bodies solved with: each body's own in a multi-body study (0 MPa
/// when a body lacks a yield strength, with no cross-body fallback when more than one body is
/// solved), else the single body's effective material.
#[must_use]
pub fn body_yields_for(session: &Session, study: &FeaStudy, res: &CompletedSolve) -> BodyYields {
    if study.is_multibody() {
        let count = study.bodies.len().max(res.bodies.len());
        let mut by_body = Vec::with_capacity(count);
        for i in 0..count {
            let (Some(body), Some(name)) = (study.bodies.get(i), res.bodies.get(i)) else {
                let name = res.bodies.get(i).cloned().unwrap_or_default();
                by_body.push((name, 0.0));
                continue;
            };
            let cad = body.use_cad_material.then(|| fx_engine_fea::cad_material::cad_material_for_body(session, name)).flatten();
            let (m, _) = fx_engine_fea::body_solved_material(study, body, cad);
            by_body.push((name.clone(), yield_mpa(m.yield_pa).unwrap_or(0.0)));
        }
        // A 1-body assembly keeps unqualified CAD face names from the worker; 2+ bodies always
        // qualify faces as `<body>::<face>` and must never borrow another body's yield.
        let fallback_mpa = if by_body.len() == 1 { by_body.first().and_then(|(_, y)| (y.is_finite() && *y > 0.0).then_some(*y)) } else { None };
        return BodyYields { by_body, fallback_mpa };
    }
    let cad = single_body_cad_material(session, study);
    let material = fx_engine_fea::cad_material::effective_material(study, cad.as_ref());
    BodyYields { by_body: Vec::new(), fallback_mpa: yield_mpa(material.yield_pa) }
}

/// Automatic contact sizing can change the delivered surface even for the same requested mesh.
/// Before reusing a probe, path or overlay, compare the actual node and corner numbering and
/// face ownership once per result. Frames may change freely and are re-read on the new overlay.
fn same_indexed_surface(prior: &CompletedSolve, next: &CompletedSolve) -> bool {
    if prior.staleness.mesh_hash != next.staleness.mesh_hash || prior.body != next.body || prior.bodies != next.bodies {
        return false;
    }
    let (Some(a), Some(b)) = (&prior.surface_field, &next.surface_field) else { return false };
    a.positions_m == b.positions_m
        && a.tri_indices == b.tri_indices
        && a.tri_face == b.tri_face
        && a.face_names == b.face_names
        && a.element_edges == b.element_edges
}

/// Every body a result covers (its world names; the single body for an older result).
#[must_use]
pub fn result_bodies(res: &CompletedSolve) -> Vec<String> {
    if res.bodies.is_empty() { vec![res.body.clone()] } else { res.bodies.clone() }
}

/// The current world name of each body of `study`, in order (`None` for an instance that no
/// longer exists). A single-body study has one: the placement it is bound to.
#[must_use]
pub fn study_body_world_names(session: &Session, study: &FeaStudy) -> Vec<Option<String>> {
    if !study.is_multibody() {
        return vec![fx_engine_fea::assembly::single_body_world_name(&session.doc, &session.model.state(), study)];
    }
    let live = fx_engine_fea::assembly::list_live_bodies(&session.doc, &session.model.state());
    study.bodies.iter().map(|b| fx_engine_fea::assembly::resolve_in(&live, &b.key)).collect()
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
            st.hovered_tie_idx = None;
            st.hovered_contact_idx = None;
            st.pending_delete_study = None;
            // Reopening checks the solver again (it may have been installed meanwhile).
            st.solver_status = None;
            st.solver_check = None;
        }
        // Glyph visibility follows the panel.
        st.bump_revision();
    }
}

/// Wrapper around [`FeaCheckJob`] that lets unit tests hold an in-flight background check
/// deterministically without relying on wall-clock timing.
struct CheckJobHandle {
    session_uid: u64,
    doc_revision: u64,
    study_id: String,
    job: Option<FeaCheckJob>,
    #[cfg(test)]
    held_rx: Option<std::sync::mpsc::Receiver<CheckOutcome>>,
}

impl CheckJobHandle {
    fn from_real(job: FeaCheckJob) -> Self {
        Self {
            session_uid: job.session_uid,
            doc_revision: job.doc_revision,
            study_id: job.study_id.clone(),
            job: Some(job),
            #[cfg(test)]
            held_rx: None,
        }
    }

    #[cfg(test)]
    fn held(session_uid: u64, doc_revision: u64, study_id: impl Into<String>, rx: std::sync::mpsc::Receiver<CheckOutcome>) -> Self {
        Self { session_uid, doc_revision, study_id: study_id.into(), job: None, held_rx: Some(rx) }
    }

    fn try_poll(&mut self) -> Option<CheckOutcome> {
        #[cfg(test)]
        if let Some(rx) = self.held_rx.as_mut() {
            return match rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(CheckOutcome::Error("FEA check thread terminated unexpectedly".into())),
            };
        }
        self.job.as_mut().and_then(FeaCheckJob::try_poll)
    }
}

/// A `sim.solve` or `sim.converge` an agent started without waiting, which the panel follows.
#[derive(Debug, Clone)]
struct CommandJob {
    job_id: String,
    session_uid: u64,
    doc_revision: u64,
    /// A mesh study (its report joins the results).
    converge: bool,
}

/// Follow the background job a `sim.solve`/`sim.converge` reply started, if it is one: the panel
/// shows its progress and Stop while it runs and its results once done, read off the window thread.
fn adopt_command_job(st: &mut State, session: &Session, reply: &Value, converge: bool) -> bool {
    let (Some(job_id), Some("running")) = (reply.get("job_id").and_then(Value::as_str), reply.get("status").and_then(Value::as_str)) else {
        return false;
    };
    // An earlier agent job runs on for its agent; the panel follows the newest one.
    st.command_job = None;
    st.cancel_job();
    st.check_job = None;
    st.check_deferred = false;
    if let Some(study_id) = reply.get("study_id").and_then(Value::as_str) {
        st.selected_study_id = Some(study_id.to_owned());
        st.last_seen_study_id = st.selected_study_id.clone();
    }
    st.last_seen_session_uid = Some(session.uid);
    st.last_seen_doc_revision = Some(session.doc_revision());
    st.command_job = Some(CommandJob { job_id: job_id.to_owned(), session_uid: session.uid, doc_revision: session.doc_revision(), converge });
    st.open = true;
    st.bump_revision();
    true
}

/// Adopt a `sim.solve` command reply into the live viewport overlay (for command palette / MCP / control channel).
pub fn load_command_result(st: &mut State, session: &Session, reply: &Value) {
    if adopt_command_job(st, session, reply, false) {
        return;
    }
    load_completed_command(st, session, reply, None);
}

/// Preserve the solver's body order, cache state and warnings. Install the matching report
/// before building contours so a withheld field never reaches the viewport.
fn load_completed_command(st: &mut State, session: &Session, reply: &Value, report: Option<ConvergenceReport>) {
    let key = if report.is_some() { "fine_summary" } else { "summary" };
    let Ok(mut summary) = serde_json::from_value::<fx_fea_types::WireResultSummary>(reply.get(key).cloned().unwrap_or(Value::Null)) else {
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
    if report.as_ref().is_some_and(|r| r.study_id != study_id || r.levels.last().is_some_and(|l| l.solve_hash != staleness.solve_hash)) {
        return;
    }
    // The convergence command separates a doubtful cycle from a converged static result.
    // Only restore it as a visibly flagged estimate. A withheld mesh still hides the fields.
    if summary.fatigue.is_none()
        && report.as_ref().is_some_and(|r| !r.safety_factor_withheld)
        && reply.get("fatigue_withheld").and_then(Value::as_bool) == Some(true)
        && let Some(raw) = reply.get("diagnostic_fatigue")
        && let Ok(f) = serde_json::from_value::<fx_fea_types::WireFatigueSummary>(raw.clone())
        && f.cycle.is_some_and(|c| c.diagnostic())
    {
        summary.fatigue = Some(f);
    }
    let cached = reply.get("cached").and_then(Value::as_bool).unwrap_or(false);
    let inferred_face_warnings = reply
        .get("inferred_face_warnings")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let cache = fx_engine_fea::command_cache_dir(session.uid, &study_id, &staleness.solve_hash);
    let surface_field = fx_engine_fea::worker::load_cached_surface_field(&staleness.solve_hash, cache.as_deref());
    let volume_field =
        summary.volume_field_file.as_ref().and_then(|_| fx_engine_fea::worker::load_cached_volume_field(&staleness.solve_hash, cache.as_deref()));

    st.cancel_job();
    st.check_job = None;
    st.check_deferred = false;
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
    let bodies = reply
        .get("bodies")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| vec![body.clone()]);
    let completed = CompletedSolve { study_id, body, bodies, cached, staleness, inferred_face_warnings, summary, surface_field, volume_field };
    // A command reply is a fresh result: reset the view as a new solve does.
    st.last_result = None;
    st.adopt_display_defaults(&completed, true);
    st.last_result = Some(Arc::new(completed));
    if let Some(report) = report {
        st.last_converge_error = None;
        st.last_convergence = Some(report);
    }
    st.show_overlay = true;
    st.open = true;
    st.rebuild_overlay();
}

/// Adopt a `sim.converge` command reply: its Fine level's results and its report.
pub fn load_converge_result(st: &mut State, session: &Session, reply: &Value) {
    if adopt_command_job(st, session, reply, true) {
        return;
    }
    let Ok(report) = serde_json::from_value::<ConvergenceReport>(reply.get("report").cloned().unwrap_or(Value::Null)) else {
        return;
    };
    load_completed_command(st, session, reply, Some(report));
}

/// The whole-model safety factor for the displayed result.
#[must_use]
pub fn headline_safety_factor(st: &State) -> HeadlineSafetyFactor {
    st.last_result.as_ref().map_or(HeadlineSafetyFactor::None, |r| fx_engine_fea::headline_safety_factor(&r.summary, st.current_convergence()))
}

/// The ribbon's and panel's Mesh Study: run the selected study on Coarse, Medium and Fine meshes
/// in the background. A drop always tracks the full event across all bodies.
///
/// # Errors
/// Why nothing started: no study yet, unsupported analysis or incomplete setup.
pub fn converge_selected(st: &mut State, session: &Session) -> Result<(), String> {
    set_open(st, Some(true));
    if st.is_converging() {
        return Ok(());
    }
    let study = selected_study_for_action(st, session)?;
    if let Some(refusal) = fx_engine_fea::converge_refusal(&study.analysis) {
        return Err(refusal.to_owned());
    }
    session_readiness(session, &study)?;
    let request = convergence_request(st, &study);
    st.start_converge(session, study, request);
    Ok(())
}

fn convergence_request(st: &State, study: &FeaStudy) -> ConvergeRequest {
    let probe_point_m = if study.analysis.is_drop_test() { None } else { st.probe_point_m() };
    ConvergeRequest { probe_point_m, ..ConvergeRequest::default() }
}

/// Start a design sweep of the selected study over `sweep_steps` evenly spaced values of
/// `sweep_param` from `sweep_min` to `sweep_max` (the panel's Run Sweep). Does nothing while a
/// sweep runs.
///
/// # Errors
/// Why nothing started: no study, an unready study, no such user parameter, or a bad range.
pub fn sweep_selected(st: &mut State, session: &Session) -> Result<(), String> {
    if st.is_sweeping() {
        return Ok(());
    }
    let study = selected_study_for_action(st, session)?;
    session_readiness(session, &study)?;
    let params = fx_engine_fea::sweep::list_user_parameters(&session.doc);
    if params.is_empty() {
        return Err("Add a user parameter (Parameters) to sweep design dimensions".to_owned());
    }
    let parameter = params
        .into_iter()
        .map(|(name, _, _)| name)
        .find(|name| *name == st.sweep_param)
        .ok_or_else(|| format!("Pick a user parameter to sweep (no `{}`)", st.sweep_param))?;
    let values = fx_engine_fea::sweep::sweep_values(None, Some(st.sweep_min), Some(st.sweep_max), Some(st.sweep_steps))?;
    st.start_sweep(session, &study.id, &parameter, values);
    Ok(())
}

/// Start a design optimization of the selected study with the Design Optimizer card's settings
/// (the panel's Optimize). Does nothing while one runs.
///
/// # Errors
/// Why nothing started: no study, an unready study, no parameter to drive, or settings the
/// engine refuses (bounds, budget, limits, an objective the study does not report).
pub fn optimize_selected(st: &mut State, session: &Session) -> Result<(), String> {
    if st.is_optimizing() {
        return Ok(());
    }
    let study = selected_study_for_action(st, session)?;
    session_readiness(session, &study)?;
    if st.optimizer.variables.is_empty() {
        return Err("Add a user parameter for the optimizer to vary".to_owned());
    }
    let request = st.optimizer.request(&study.id);
    fx_engine_fea::optimize::check_request(&session.doc, &request)?;
    st.start_optimize(session, request);
    Ok(())
}

/// The results on screen as a shared handle, when they are current for the selected study.
fn current_result_arc(st: &State) -> Result<Arc<CompletedSolve>, String> {
    let res = st.last_result.as_ref().ok_or_else(|| "Solve the study first".to_owned())?;
    if st.status != ResultStatus::UpToDate || st.selected_study_id.as_deref() != Some(res.study_id.as_str()) {
        return Err("The results are out of date: solve the study again first".to_owned());
    }
    Ok(Arc::clone(res))
}

fn note_export_error(st: &mut State, why: &str) {
    st.export_notice_is_error = true;
    st.last_export_notice = Some(why.to_owned());
    st.bump_revision();
}

fn build_vtu_export_task(st: &State, cache_dir: Option<&str>) -> Result<ExportTask, String> {
    let completed = current_result_arc(st)?;
    if completed.surface_field.is_none() {
        return Err("These results carry no surface field to export".to_owned());
    }
    let cache_dir = cache_dir.or(st.export_cache_dir.as_deref()).map(str::to_owned);
    Ok(ExportTask::Vtu { completed, selected_frame: st.active_frame().idx, cache_dir })
}

/// The ribbon's and panel's Export VTU: snapshot the displayed surface results and write them off
/// the window thread to `<cache>/exports/` without overwriting an earlier design or export.
///
/// # Errors
/// No current results, no surface field, or too many exports already running.
pub fn export_vtu_selected(st: &mut State) -> Result<(), String> {
    export_vtu_selected_in(st, None)
}

/// [`export_vtu_selected`] into `cache_dir`'s `exports` folder (`None`: the FEA cache folder).
///
/// # Errors
/// As [`export_vtu_selected`].
pub fn export_vtu_selected_in(st: &mut State, cache_dir: Option<&str>) -> Result<(), String> {
    let started = build_vtu_export_task(st, cache_dir).and_then(|task| st.start_export_task(task));
    if let Err(why) = &started {
        note_export_error(st, why);
    }
    started
}

fn build_vtu_series_export_task(st: &State, cache_dir: Option<&str>) -> Result<ExportTask, String> {
    let completed = current_result_arc(st)?;
    if completed.surface_field.is_none() {
        return Err("These results carry no surface field to export".to_owned());
    }
    if !fx_engine_fea::export_vtu::is_frame_series_summary(&completed.summary) && !fx_engine_fea::export_vtu::is_mode_summary(&completed.summary) {
        return Err("Export All Frames needs a frame series or mode shapes".to_owned());
    }
    let cache_dir = cache_dir.or(st.export_cache_dir.as_deref()).map(str::to_owned);
    Ok(ExportTask::VtuSeries { completed, cache_dir })
}

/// The panel's Export All Frames: one surface `.vtu` per frame (or mode shape) beside a ParaView
/// `.pvd` collection in `<cache>/exports/`, written off the window thread without overwriting an
/// earlier export.
///
/// # Errors
/// No current results, results without frames or mode shapes, or too many exports running.
pub fn export_vtu_series_selected(st: &mut State) -> Result<(), String> {
    export_vtu_series_selected_in(st, None)
}

/// [`export_vtu_series_selected`] into `cache_dir`'s `exports` folder (`None`: the FEA cache folder).
///
/// # Errors
/// As [`export_vtu_series_selected`].
pub fn export_vtu_series_selected_in(st: &mut State, cache_dir: Option<&str>) -> Result<(), String> {
    let started = build_vtu_series_export_task(st, cache_dir).and_then(|task| st.start_export_task(task));
    if let Err(why) = &started {
        note_export_error(st, why);
    }
    started
}

/// The density threshold the topology Export Sculpted STL cuts at: the Solid Threshold while
/// Isolate is on (what the view shows as solid), else
/// [`fx_engine_fea::export_iso::DEFAULT_STL_THRESHOLD`]; always inside the exporter's range.
#[must_use]
pub fn stl_export_threshold(st: &State) -> f32 {
    let (lo, hi) = fx_engine_fea::export_iso::STL_THRESHOLD_RANGE;
    let t = if st.iso_clip && st.solid_threshold.is_finite() { st.solid_threshold } else { fx_engine_fea::export_iso::DEFAULT_STL_THRESHOLD };
    t.clamp(lo, hi)
}

fn build_stl_export_task(st: &State, cache_dir: Option<&str>) -> Result<ExportTask, String> {
    let completed = current_result_arc(st)?;
    if !is_topology_solve(&completed) {
        return Err("Export Sculpted STL needs topology optimization results".to_owned());
    }
    if completed.volume_field.is_none() {
        return Err("These results carry no volume field to sculpt (solve the study again)".to_owned());
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (completed, cache_dir);
        Err("Saving an STL needs the desktop app".to_owned())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_dir = cache_dir.or(st.export_cache_dir.as_deref()).map(str::to_owned);
        Ok(ExportTask::Stl { completed, threshold: stl_export_threshold(st), cache_dir })
    }
}

/// The topology results' Export Sculpted STL: snapshot the displayed solid region (density at or
/// above [`stl_export_threshold`]) and write it off the window thread to `<cache>/exports/` in
/// millimetres without overwriting an earlier design or export.
///
/// # Errors
/// No current topology results with a volume field, the browser build (no file system), or too
/// many exports already running.
pub fn export_stl_selected(st: &mut State) -> Result<(), String> {
    export_stl_selected_in(st, None)
}

/// [`export_stl_selected`] into `cache_dir`'s `exports` folder (`None`: the FEA cache folder).
///
/// # Errors
/// As [`export_stl_selected`].
pub fn export_stl_selected_in(st: &mut State, cache_dir: Option<&str>) -> Result<(), String> {
    let started = build_stl_export_task(st, cache_dir).and_then(|task| st.start_export_task(task));
    if let Err(why) = &started {
        note_export_error(st, why);
    }
    started
}

fn build_report_export_task(st: &State, session: &Session, cache_dir: Option<&str>) -> Result<ExportTask, String> {
    let completed = current_result_arc(st)?;
    let study = fx_engine_fea::load_studies(&session.doc)
        .studies
        .into_iter()
        .find(|s| s.id == completed.study_id)
        .ok_or_else(|| "The study is no longer in the design".to_owned())?;
    let cad = single_body_cad_material(session, &study);
    let (material, material_from_cad) = fx_engine_fea::solved_material(&study, cad);
    let body_materials: Vec<(String, WireMaterial, bool)> = if study.is_multibody() {
        study
            .bodies
            .iter()
            .zip(completed.bodies.iter())
            .map(|(body, name)| {
                let cad = fx_engine_fea::cad_material::cad_material_for_body(session, name);
                let (m, from_cad) = fx_engine_fea::body_solved_material(&study, body, cad);
                (name.clone(), m, from_cad)
            })
            .collect()
    } else {
        Vec::new()
    };
    let convergence = st.current_convergence().cloned();
    let cache_dir = cache_dir.or(st.export_cache_dir.as_deref()).map(str::to_owned);
    Ok(ExportTask::Html(Box::new(HtmlExportTask { completed, study, material, material_from_cad, body_materials, convergence, cache_dir })))
}

/// The ribbon's and panel's HTML Report: snapshot the displayed results (with their study,
/// materials and mesh study) and render/write off the window thread (including worker info probe)
/// to `<cache>/exports/` without overwriting an earlier design or export.
///
/// # Errors
/// No current results or study, or too many exports already running.
pub fn export_report_selected(st: &mut State, session: &Session) -> Result<(), String> {
    export_report_selected_in(st, session, None)
}

/// [`export_report_selected`] into `cache_dir`'s `exports` folder (`None`: the FEA cache folder).
///
/// # Errors
/// As [`export_report_selected`].
pub fn export_report_selected_in(st: &mut State, session: &Session, cache_dir: Option<&str>) -> Result<(), String> {
    let started = build_report_export_task(st, session, cache_dir).and_then(|task| st.start_export_task(task));
    if let Err(why) = &started {
        note_export_error(st, why);
    }
    started
}

/// The ribbon's New Study: open the panel with its study name field focused.
pub fn request_new_study(st: &mut State) {
    set_open(st, Some(true));
    st.focus_new_study = true;
}

/// The ribbon's Run Study: open the panel and solve its selected study in the background.
///
/// # Errors
/// Why nothing started: no study yet, or the study is not ready ([`study_readiness`]).
pub fn solve_selected(st: &mut State, session: &Session) -> Result<(), String> {
    set_open(st, Some(true));
    if st.is_running() {
        return Ok(());
    }
    let study = selected_study_for_action(st, session)?;
    session_readiness(session, &study)?;
    st.start_job(session, study);
    Ok(())
}

/// The material `study` would solve with: the CAD body's material when the study follows it and
/// it has elastic data, else the study's own.
#[must_use]
pub fn solve_material(session: &Session, study: &FeaStudy) -> fx_fea_types::WireMaterial {
    let cad = single_body_cad_material(session, study);
    fx_engine_fea::solved_material(study, cad).0
}

/// The solve bar's warning, before the solve, when single-body `study` follows its CAD body's
/// material but the body has none with elastic data, so it would solve with the fallback material
/// (structural steel unless the study names another). The solve's result repeats it.
#[must_use]
pub fn fallback_material_note(session: &Session, study: &FeaStudy) -> Option<String> {
    if study.is_multibody() || !study.use_cad_material || study.body.trim().is_empty() {
        return None;
    }
    let world = single_body_world(session, study);
    let cad = world.as_deref().map(|w| body_cad_material(session, w)).unwrap_or_default();
    let (material, from_cad) = fx_engine_fea::solved_material(study, cad.material);
    (!from_cad).then(|| fx_engine_fea::fallback_material_warning(world.as_deref().unwrap_or(&study.body), cad.assigned.as_deref(), &material))
}

/// What the design says about the material of the body the world shows as `world`.
pub(crate) fn body_cad_material(session: &Session, world: &str) -> fx_engine_fea::cad_material::CadMaterialInfo {
    fx_engine_fea::cad_material::cad_material_info_world(&session.doc, &session.model.state(), world)
}

/// The current world name of the placement single-body `study` is bound to (copies renamed or
/// reordered keep it), else the body its `body` names; `None` when its bound placement is gone.
#[must_use]
pub fn single_body_world(session: &Session, study: &FeaStudy) -> Option<String> {
    fx_engine_fea::assembly::single_body_world_name(&session.doc, &session.model.state(), study)
}

/// The mass density (kg/m³) `study` would solve with ([`solve_material`]).
#[must_use]
pub fn solve_density(session: &Session, study: &FeaStudy) -> Option<f64> {
    solve_material(session, study).density_kg_m3
}

/// [`study_readiness_with`] for the materials `study` would solve with in `session`, then
/// [`materials_readiness`]: every property the analysis needs, on every body.
///
/// # Errors
/// What the study still lacks, in words for the panel.
pub fn session_readiness(session: &Session, study: &FeaStudy) -> Result<(), String> {
    let materials = solve_materials(session, study);
    // The setup checks see the body that lacks a property, if any (else the first body).
    let worst = |get: fn(&WireMaterial) -> Option<f64>| {
        materials.iter().map(|(_, m)| get(m)).find(|v| !positive(*v)).or_else(|| materials.first().map(|(_, m)| get(m))).flatten()
    };
    study_readiness_with(study, worst(|m| m.density_kg_m3), worst(|m| m.conductivity_w_m_k))?;
    materials_readiness(study, &materials)
}

/// Whether every body's material in `materials` (labelled, as [`solve_materials`] gives them) has
/// each property `study`'s analysis needs ([`MaterialGap`]).
///
/// # Errors
/// The first body lacking a property, and which property, in words for the panel.
pub fn materials_readiness(study: &FeaStudy, materials: &[(String, WireMaterial)]) -> Result<(), String> {
    for (label, material) in materials {
        if let Some(gap) = material_gap_of(study, material) {
            return Err(format!(
                "Study `{}` needs {} for body `{label}`, and its material `{}` has none: pick a material preset or set it",
                study.name,
                gap.property(),
                material.name
            ));
        }
    }
    Ok(())
}

/// Whether a material value is usable: finite and above zero.
fn positive(v: Option<f64>) -> bool {
    v.is_some_and(|v| v.is_finite() && v > 0.0)
}

/// Whether `study` can be solved. A static study needs a support and a load; a modal study needs
/// a positive density (`density_kg_m3`, the solved-with material's) but neither supports nor loads;
/// a linear buckling study needs a support and a load (its preload), plus a density only when a
/// gravity or centrifugal load needs mass. A thermal study needs a temperature condition or a
/// convection load (a heat sink); a thermal stress study needs that and a structural support
/// (the thermal expansion is its load).
///
/// # Errors
/// What the study still lacks, in words for the panel.
pub fn study_readiness(study: &FeaStudy, density_kg_m3: Option<f64>) -> Result<(), String> {
    study_readiness_with(study, density_kg_m3, study.material.conductivity_w_m_k)
}

/// [`study_readiness`] with the solved-with material's thermal conductivity too: a thermal,
/// thermal stress or transient thermal study, or a CFD study with conjugate heat transfer, needs
/// a positive conductivity.
///
/// # Errors
/// What the study still lacks, in words for the panel.
pub fn study_readiness_with(study: &FeaStudy, density_kg_m3: Option<f64>, conductivity_w_m_k: Option<f64>) -> Result<(), String> {
    let has_density = positive(density_kg_m3);
    let has_conductivity = positive(conductivity_w_m_k);
    if (study.analysis.is_static() || study.analysis.is_modal()) && shell_needs_faces(study) {
        return Err(format!(
            "The thin-wall shell of study `{}` needs its faces: select one skin (or the mid-surface) of each wall in the 3D view, then press Pick Faces",
            study.name
        ));
    }
    match study.analysis {
        WireAnalysisType::Modal { .. } => {
            if !has_density {
                return Err(format!("Modal study `{}` needs a material with a positive density", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::Buckle { .. } => {
            if !has_structural_setup(study) {
                return Err(format!("Buckling study `{}` needs at least one support and one load (the preload)", study.name));
            }
            if needs_mass(study) && !has_density {
                return Err(format!("Buckling study `{}` has a gravity or centrifugal load: its material needs a positive density", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::Thermal | WireAnalysisType::ThermalStress { .. } => {
            if !has_heat_sink(study) {
                return Err(format!("Thermal study `{}` needs a fixed temperature or a convection load (somewhere for the heat to go)", study.name));
            }
            if study.analysis.is_thermal_stress() && !study.constraints.iter().any(|c| !c.is_thermal()) {
                return Err(format!("Thermal stress study `{}` needs at least one support", study.name));
            }
            if !has_conductivity {
                return Err(format!("Thermal study `{}` needs a material with a positive thermal conductivity", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::NonlinearStatic { .. } => {
            if !has_structural_setup(study) {
                return Err(format!("Nonlinear study `{}` needs at least one support and one load", study.name));
            }
            if !study.contacts.is_empty() && !study.is_multibody() {
                return Err(format!("Nonlinear study `{}` has contact pairs but only one body", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::TransientThermal { .. } => {
            // Heat storage sets the temperature level, so no heat sink is needed; but with no
            // thermal condition at all nothing heats or cools the part.
            if !study.constraints.iter().any(|c| c.is_thermal()) && !study.loads.iter().any(|l| l.is_thermal()) {
                return Err(format!(
                    "Transient thermal study `{}` needs a temperature, heat or convection condition (nothing heats or cools the part)",
                    study.name
                ));
            }
            if !has_density {
                return Err(format!("Transient thermal study `{}` needs a material with a positive density (it stores heat)", study.name));
            }
            if !has_conductivity {
                return Err(format!("Transient thermal study `{}` needs a material with a positive thermal conductivity", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::Harmonic { .. } => {
            // Inertia holds a free part at every frequency above zero: supports are optional.
            if !study.loads.iter().any(|l| !l.is_thermal()) {
                return Err(format!("Harmonic study `{}` needs at least one mechanical load (the force that drives the vibration)", study.name));
            }
            if !has_density {
                return Err(format!("Harmonic study `{}` needs a material with a positive density", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::TopologyOpt { .. } => {
            if !is_single_solid(study) {
                return Err(format!("Topology study `{}` needs a single solid body (no shells)", study.name));
            }
            if !has_structural_setup(study) {
                return Err(format!("Topology study `{}` needs at least one support and one load", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::DropTest { .. } => {
            // The floor stops the part: no supports or loads are needed, only its mass.
            if study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some()) {
                return Err(format!("Drop test `{}` needs solid bodies (no shells)", study.name));
            }
            if !has_density {
                return Err(format!("Drop test `{}` needs a material with a positive density", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::RandomVibration { .. } => {
            // The base excitation enters through the supports.
            if !study.constraints.iter().any(|c| !c.is_thermal()) {
                return Err(format!("Random vibration study `{}` needs at least one support (where the base shakes the part)", study.name));
            }
            if !has_density {
                return Err(format!("Random vibration study `{}` needs a material with a positive density", study.name));
            }
            return Ok(());
        }
        WireAnalysisType::CfdFlow { thermal_coupling, .. } => {
            // The flow surrounds the solid: no supports, loads or density are needed.
            if study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some()) {
                return Err(format!("CFD study `{}` needs a solid body for the air to flow around (no shells)", study.name));
            }
            if thermal_coupling && !has_conductivity {
                return Err(format!(
                    "CFD study `{}` heats the solid (conjugate heat transfer): its material needs a positive thermal conductivity",
                    study.name
                ));
            }
            return Ok(());
        }
        WireAnalysisType::Static => {}
    }
    if !has_structural_setup(study) {
        return Err(format!("Study `{}` needs at least one support and one load", study.name));
    }
    Ok(())
}

/// Whether `study` has a thin-wall shell with no faces picked. The worker refuses one: every face
/// of the solid would become a full-thickness shell, a closed box several times too stiff.
#[must_use]
pub fn shell_needs_faces(study: &FeaStudy) -> bool {
    study.shell.iter().chain(study.bodies.iter().filter_map(|b| b.shell.as_ref())).any(|s| s.face_names.is_empty())
}

/// Whether `study` is one solid body (no extra bodies, no shell idealization): what a topology
/// optimization needs.
#[must_use]
pub fn is_single_solid(study: &FeaStudy) -> bool {
    !study.is_multibody() && study.shell.is_none() && study.bodies.iter().all(|b| b.shell.is_none())
}

/// Whether `study` has a structural support and a structural load (thermal items do not count).
fn has_structural_setup(study: &FeaStudy) -> bool {
    study.constraints.iter().any(|c| !c.is_thermal()) && study.loads.iter().any(|l| !l.is_thermal())
}

/// Whether `study` has somewhere for heat to go: a fixed temperature or a convection load.
#[must_use]
pub fn has_heat_sink(study: &FeaStudy) -> bool {
    study.constraints.iter().any(|c| matches!(c, WireConstraint::Temperature { .. }))
        || study.loads.iter().any(|l| matches!(l, WireLoad::Convection { .. }))
}

/// Whether `completed` is a pure thermal solve: thermal results with no stress (a thermal stress
/// solve carries its stress-free reference temperature and a von Mises field). A transient
/// thermal solve is one.
fn is_thermal_only_solve(completed: &CompletedSolve) -> bool {
    if is_transient_solve(completed) {
        return true;
    }
    let Some(thermal) = completed.summary.thermal.as_ref() else { return false };
    if thermal.reference_temp_c.is_some() {
        return false;
    }
    match completed.surface_field.as_ref() {
        Some(sf) => sf.field(0, fx_fea_types::FIELD_VON_MISES_AVG).is_none(),
        None => completed.summary.max_von_mises_pa <= 0.0,
    }
}

/// Whether `completed` holds mode shapes (a modal or a linear buckling solve; harmonic, random
/// vibration and other non-mode solves are excluded even when they carry modal metadata).
fn is_mode_solve(completed: &CompletedSolve) -> bool {
    fx_engine_fea::export_vtu::is_mode_summary(&completed.summary)
}

/// Whether `completed` is a transient thermal solve (its frames are saved times).
fn is_transient_solve(completed: &CompletedSolve) -> bool {
    completed.summary.transient_thermal.is_some()
}

/// Whether `completed` is a harmonic frequency response solve (its frames are swept frequencies).
fn is_harmonic_solve(completed: &CompletedSolve) -> bool {
    completed.summary.harmonic.is_some()
}

/// Whether `completed` is a SIMP topology optimization (its frames are density iterations).
fn is_topology_solve(completed: &CompletedSolve) -> bool {
    completed.summary.topology.is_some()
}

/// Whether `completed` is a nonlinear static solve (its frames are converged load increments).
fn is_nonlinear_solve(completed: &CompletedSolve) -> bool {
    completed.summary.nonlinear.is_some()
}

/// Whether `completed` is an explicit dynamics drop test (its frames are output times).
fn is_drop_solve(completed: &CompletedSolve) -> bool {
    completed.summary.drop_test.is_some()
}

/// Whether `completed` is a random vibration solve (frame 0 the 1σ response, frame 1 the 3σ).
fn is_psd_solve(completed: &CompletedSolve) -> bool {
    completed.summary.psd.is_some()
}

/// Whether `completed` is a CFD airflow solve (its fields are velocity and pressure, and, with
/// conjugate heat transfer, temperature).
fn is_cfd_solve(completed: &CompletedSolve) -> bool {
    completed.summary.cfd.is_some()
}

/// The deformation scale a drop test opens with: true scale.
pub const DROP_DEFORM_SCALE: f32 = 1.0;

/// The surface frame of a drop test's largest stress: the frame with the largest von Mises
/// value when the frames carry that field, else the history's peak point, else the last frame.
#[must_use]
pub fn drop_peak_frame(drop: &fx_fea_types::WireDropSummary, field: &fx_fea_types::WireSurfaceField) -> usize {
    fx_engine_fea::export_vtu::drop_peak_frame(drop, field)
}

/// The load factor λ in a nonlinear increment frame's label (`λ = 0.25`).
#[must_use]
pub fn frame_load_factor(label: &str) -> Option<f64> {
    let (_, value) = label.split_once('=')?;
    value.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The history point (of `history`) that surface frame `frame` of a nonlinear result shows. The
/// worker may thin the increment frames, so a frame naming its history point
/// ([`fx_fea_types::SurfaceFrame::sample_index`]) is that point; otherwise (an older result) the
/// last frame is the last point, frames and points of equal count pair one to one, else the
/// nearest load factor (the frame's exact value, else its label's; spread by position when a
/// frame carries none).
#[must_use]
pub fn history_index_of_frame(field: &fx_fea_types::WireSurfaceField, history: &[fx_fea_types::WireIncrementPoint], frame: usize) -> Option<usize> {
    let frames = field.frames.len();
    let last_point = history.len().checked_sub(1)?;
    if frame >= frames {
        return None;
    }
    if let Some(i) = field.frame(frame).and_then(|f| f.sample_index).and_then(|i| usize::try_from(i).ok()).filter(|&i| i <= last_point) {
        return Some(i);
    }
    if frame + 1 == frames {
        return Some(last_point);
    }
    if frames == history.len() {
        return Some(frame);
    }
    if let Some(lambda) = field.frame(frame).and_then(|f| f.value.filter(|v| v.is_finite()).or_else(|| frame_load_factor(&f.label))) {
        let nearest = history
            .iter()
            .enumerate()
            .filter(|(_, p)| p.load_factor.is_finite())
            .min_by(|(_, a), (_, b)| (a.load_factor - lambda).abs().total_cmp(&(b.load_factor - lambda).abs()))
            .map(|(i, _)| i);
        if nearest.is_some() {
            return nearest;
        }
    }
    let spread = frame.saturating_mul(last_point) / (frames - 1).max(1);
    Some(spread.min(last_point))
}

/// Cancel an active background FEA solve, design sweep or design optimization (Escape key hook).
pub fn cancel(st: &mut State) -> bool {
    let solving = st.cancel_job();
    let sweeping = st.cancel_sweep();
    st.cancel_optimize() || sweeping || solving
}

/// Why a design's saved simulation studies cannot be shown or edited here. The stored metadata is
/// never touched: a newer SolidCraft (or a repair) can still read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudiesProblem {
    /// The panel banner's first line.
    pub headline: &'static str,
    /// The engine's reason, naming the stored and supported schema versions.
    pub detail: String,
}

/// The banner headline for studies saved by a newer SolidCraft.
pub const NEWER_STUDIES_HEADLINE: &str = "This design's simulation studies were saved by a newer SolidCraft; update to edit them.";
/// The banner headline for saved studies that cannot be read.
pub const UNREADABLE_STUDIES_HEADLINE: &str =
    "This design's simulation studies cannot be read, so they cannot be edited or solved here. They are left unchanged.";

/// The design's saved simulation studies, or why they cannot be used ([`StudiesProblem`]):
/// an unsupported schema version or malformed metadata ([`fx_engine_fea::try_load_studies`]).
///
/// # Errors
/// The stored studies were saved by a newer SolidCraft or are unreadable.
pub fn saved_studies(session: &Session) -> Result<fx_fea_types::FeaDocumentData, StudiesProblem> {
    fx_engine_fea::try_load_studies(&session.doc).map_err(|detail| {
        let stored = session.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY).and_then(|raw| raw.get("version")).and_then(Value::as_u64);
        let newer = stored.is_some_and(|v| v > u64::from(fx_fea_types::STUDY_SCHEMA_VERSION));
        StudiesProblem { headline: if newer { NEWER_STUDIES_HEADLINE } else { UNREADABLE_STUDIES_HEADLINE }, detail }
    })
}

/// The selected study for a user's action (Solve, Mesh Study, Sweep, Optimize), or why there is
/// none: no study yet, or saved studies this SolidCraft cannot use.
fn selected_study_for_action(st: &mut State, session: &Session) -> Result<FeaStudy, String> {
    if let Err(problem) = saved_studies(session) {
        return Err(problem.headline.to_owned());
    }
    find_selected_study(st, session).ok_or_else(|| "Create a simulation study first".to_owned())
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
    // A window draws the app: long `sim.*` commands start background jobs instead of waiting.
    fx_engine_fea::jobs::set_window_present(true);
    tick_jobs(st, session, ctx);
    tick_solver_check(st);
    if st.open || st.show_overlay && st.status == ResultStatus::UpToDate {
        st.refresh_yields(session);
    }
    tick_animation(st, ctx);
    st.refresh_glyphs(session);
}

/// Pick up a finished solver check (the panel starts one each time it is shown after opening).
/// Never waits and asks for no frames: the check's thread repaints once it reports.
fn tick_solver_check(st: &mut State) {
    if let Some(status) = st.solver_check.as_mut().and_then(solver_status::SolverCheckJob::try_poll) {
        st.solver_status = Some(status);
        st.solver_check = None;
    }
}

/// Whether the animation runs this frame: playing, overlay shown and valid, and a modal or
/// buckling result with at least one mode shape, or a deformed static or thermal stress result.
#[must_use]
pub fn animation_active(st: &State) -> bool {
    let animatable = st.is_flowing_result()
        || (st.is_mode_result() && st.mode_frame_count() > 0)
        || (st.is_load_ramp_result() && st.deform_scale.abs() > 1e-9)
        || (st.harmonic_vibrate && st.is_harmonic_result() && st.mode_frame_count() > 0 && st.deform_scale.abs() > 1e-9)
        || (!(st.harmonic_vibrate && st.is_harmonic_result()) && st.playable_frame_count() > 1);
    st.anim_playing && st.show_overlay && st.is_overlay_valid() && animatable
}

/// Advance the mode-shape animation by the frame's elapsed time and redraw. Asks for a repaint
/// only while animating; otherwise it asks for none, so an idle window stays idle.
fn tick_animation(st: &mut State, ctx: &egui::Context) {
    if !animation_active(st) {
        st.anim_last_time = None;
        return;
    }
    let now = ctx.input(|i| i.time);
    let dt = st.anim_last_time.map_or(0.0, |t| if (now - t).is_finite() { (now - t).clamp(0.0, MAX_ANIM_STEP_S) } else { 0.0 });
    st.anim_last_time = Some(now);
    let speed = if st.anim_speed_hz.is_finite() { st.anim_speed_hz.clamp(0.0, MAX_ANIM_SPEED_HZ) } else { DEFAULT_ANIM_SPEED_HZ };
    ctx.request_repaint();
    if st.is_flowing_result() {
        // The streamline arrowheads glide downstream; the field itself holds still.
        st.advance_streamline_phase(dt as f32 * speed);
        return;
    }
    if st.is_frame_series_result() && !(st.harmonic_vibrate && st.is_harmonic_result()) {
        step_increments(st, dt as f32 * speed * INCREMENT_STEPS_PER_CYCLE);
        return;
    }
    st.anim_phase = (st.anim_phase + dt as f32 * speed).rem_euclid(1.0);
    st.rebuild_overlay();
}

/// Advance a frame-series result's playback by `steps` frames (fractions accumulate), wrapping
/// from the last frame back to the first. Only whole steps redraw.
fn step_increments(st: &mut State, steps: f32) {
    let frames = st.playable_frame_count();
    if frames < 2 || !steps.is_finite() || steps <= 0.0 {
        return;
    }
    st.increment_clock += steps;
    let whole = st.increment_clock.floor();
    if whole < 1.0 {
        return;
    }
    st.increment_clock -= whole;
    let advance = (whole as usize) % frames;
    let next = (st.active_increment_idx() + advance) % frames;
    st.set_active_increment(next);
}

fn tick_jobs(st: &mut State, session: &Session, ctx: &egui::Context) {
    let cur_uid = session.uid;
    let cur_rev = session.doc_revision();

    // 1. Session / document tab switch: drop everything immediately.
    if st.last_seen_session_uid != Some(cur_uid) {
        // An agent's job runs on for the agent (`sim.status`); the panel stops following it.
        st.command_job = None;
        st.cancel_job();
        st.check_job = None;
        st.check_deferred = false;
        st.export_jobs.clear();
        st.pending_export_completions.clear();
        st.clear_tie_suggestions();
        st.clear_sweep();
        st.clear_optimize();
        st.selected_study_id = None;
        // Another design's study may share the id: never carry a delete confirmation, a draft
        // or a note across.
        st.pending_delete_study = None;
        st.editing = None;
        st.setup_notice = None;
        st.clear_results();
        st.reset_document_view();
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
        if st.command_job.as_ref().is_some_and(|j| j.doc_revision != cur_rev) {
            // The agent's job solves the design it was given; its results no longer fit this one.
            st.command_job = None;
            st.active_progress = None;
        }
        if st.converge_job.as_ref().is_some_and(|j| j.doc_revision != cur_rev) {
            st.cancel_converge();
        }
        st.check_job = None;
        st.check_deferred = false;
        // Suggestions, a mesh study and an export describe the old revision.
        st.clear_tie_suggestions();
        st.clear_trust();
        st.reset_animation();
        st.drag_drafts.clear();

        let had_result = st.last_result.is_some() || st.cached_overlay.is_some() || st.status == ResultStatus::UpToDate;
        let active_study = find_selected_study(st, session);
        st.last_seen_study_id = st.selected_study_id.clone();

        if let Some(study) = active_study {
            if st.open || (st.show_overlay && had_result) {
                st.start_check_job(session, study);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            } else if had_result {
                st.check_deferred = true;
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
        st.check_deferred = false;
        st.clear_tie_suggestions();
        st.clear_trust();
        st.reset_animation();
        st.drag_drafts.clear();
        let active_study = find_selected_study(st, session);
        let result_matches_current = st.last_result.is_some()
            && st.result_session_uid == Some(cur_uid)
            && st.result_doc_revision == Some(cur_rev)
            && st.result_study_id == st.selected_study_id
            && st.last_result.as_ref().is_some_and(|r| r.surface_field.is_none() || st.cached_overlay.is_some());
        if result_matches_current {
            // Returning to a study whose in-memory result is already valid for this exact
            // (session, revision) restores UpToDate immediately instead of dropping B's check
            // and stranding the panel in Checking.
            if st.status != ResultStatus::UpToDate {
                st.status = ResultStatus::UpToDate;
                st.bump_revision();
            }
        } else {
            st.bump_revision();
            if let Some(study) = active_study {
                if !st.is_running() {
                    if st.open || st.show_overlay {
                        st.start_check_job(session, study);
                        ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    } else {
                        st.check_deferred = true;
                        if st.status == ResultStatus::UpToDate || st.status == ResultStatus::Checking {
                            st.status = ResultStatus::Stale { reason: "Model or study changed".into() };
                        }
                    }
                }
            } else {
                st.clear_results();
            }
        }
    }

    if (st.check_deferred || (st.status == ResultStatus::Checking && st.check_job.is_none())) && (st.open || st.show_overlay) && !st.is_running() {
        st.check_deferred = false;
        if let Some(study) = find_selected_study(st, session) {
            st.start_check_job(session, study);
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else {
            st.clear_results();
        }
    } else if st.status == ResultStatus::Checking && st.check_job.is_none() && !st.is_running() {
        st.check_deferred = true;
        st.status = ResultStatus::Stale { reason: "Model or study changed".into() };
        st.bump_revision();
    }

    // 4. Poll background staleness / cache-hit / broken-BC check job.
    let check_done = st.check_job.as_mut().and_then(CheckJobHandle::try_poll);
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
                    st.adopt_display_defaults(&completed, false);
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(Arc::new(completed));
                    st.status = ResultStatus::UpToDate;
                    st.rebuild_overlay();
                }
                CheckOutcome::BrokenBc { missing_faces } => {
                    st.cached_overlay = None;
                    st.result_doc_revision = None;
                    st.status = ResultStatus::BrokenBc { missing_faces };
                    st.bump_revision();
                }
                CheckOutcome::BrokenBody => {
                    let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == done_check.study_id);
                    let missing_faces = match study {
                        Some(study) if study.is_multibody() => {
                            let names = study_body_world_names(session, &study);
                            let gone: Vec<String> = names
                                .iter()
                                .enumerate()
                                .filter(|(_, n)| n.is_none())
                                .map(|(i, _)| format!("Body '{}' missing", fx_engine_fea::assembly::study_body_label(&study, i)))
                                .collect();
                            if gone.is_empty() { vec!["A study body is missing".to_owned()] } else { gone }
                        }
                        Some(study) => vec![format!("Body '{}' missing", study.body)],
                        None => vec!["Body '<unknown>' missing".to_owned()],
                    };
                    st.cached_overlay = None;
                    st.result_doc_revision = None;
                    st.status = ResultStatus::BrokenBc { missing_faces };
                    st.bump_revision();
                }
                CheckOutcome::Stale { .. } => {
                    st.cached_overlay = None;
                    st.result_doc_revision = None;
                    if st.last_result.as_ref().is_some_and(|r| r.study_id == done_check.study_id) {
                        st.status = ResultStatus::Stale { reason: "Model or study changed".into() };
                    } else {
                        st.last_result = None;
                        st.result_session_uid = None;
                        st.result_study_id = None;
                        st.status = ResultStatus::Empty;
                    }
                    st.bump_revision();
                }
                CheckOutcome::Error(message) => {
                    st.cached_overlay = None;
                    st.result_doc_revision = None;
                    st.status = ResultStatus::Failed { message, wire_error: None };
                    st.bump_revision();
                }
            }
            ctx.request_repaint();
        }
    }

    // 4b. Poll Suggest Ties: suggestions for another revision, session or study are dropped.
    let suggest_done = st.suggest_job.as_mut().and_then(FeaSuggestJob::try_poll);
    if st.suggest_job.is_some() && suggest_done.is_none() {
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
    }
    if let Some(outcome) = suggest_done
        && let Some(done) = st.suggest_job.take()
    {
        let current = done.session_uid == cur_uid && done.doc_revision == cur_rev && st.selected_study_id.as_deref() == Some(done.study_id.as_str());
        if current {
            match outcome {
                Ok(suggestions) => {
                    st.tie_suggestions = suggestions;
                    st.tie_suggest_error = None;
                }
                Err(fail) => {
                    st.tie_suggestions.clear();
                    st.tie_suggest_error = Some(fail.message);
                }
            }
        } else {
            st.tie_suggestions.clear();
            st.tie_suggestions_study = None;
        }
        st.bump_revision();
        ctx.request_repaint();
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
                    st.adopt_display_defaults(&completed, true);
                    st.selected_study_id = Some(completed.study_id.clone());
                    st.last_seen_study_id = Some(completed.study_id.clone());
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(Arc::new(completed));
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
                    st.result_doc_revision = None;
                    st.status = ResultStatus::Failed { message: fail.message, wire_error: fail.wire_error.map(|e| *e) };
                    st.bump_revision();
                }
                ctx.request_repaint();
            }
        }
    }

    // 5b. Follow a solve or mesh study an agent started without waiting.
    tick_command_job(st, cur_uid, cur_rev, ctx);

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
                    st.adopt_display_defaults(&completed, false);
                    st.selected_study_id = Some(completed.study_id.clone());
                    st.last_seen_study_id = Some(completed.study_id.clone());
                    st.result_session_uid = Some(cur_uid);
                    st.result_doc_revision = Some(cur_rev);
                    st.result_study_id = Some(completed.study_id.clone());
                    st.last_result = Some(Arc::new(completed));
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

    // 7. Poll the design sweep. It solves a snapshot, so a later edit (such as applying one of
    //    its points) keeps its report; only a tab switch (step 1) drops it.
    tick_sweep(st, cur_uid, ctx);
    // 8. Poll the design optimization (a snapshot too, like the sweep).
    tick_optimize(st, cur_uid, ctx);
    // 9. Poll background exports of immutable displayed snapshots (edits preserve current state).
    tick_export(st, cur_uid, ctx);
}

/// Poll in-flight background exports: report completion or error without mutating displayed results.
fn tick_export(st: &mut State, cur_uid: u64, ctx: &egui::Context) {
    if st.export_jobs.is_empty() {
        return;
    }
    let mut remaining = Vec::with_capacity(st.export_jobs.len());
    let mut finished_any = false;
    for mut job in std::mem::take(&mut st.export_jobs) {
        match job.try_poll() {
            None => remaining.push(job),
            Some(outcome) => {
                finished_any = true;
                if job.session_uid.is_none_or(|uid| uid == cur_uid) {
                    st.record_export_outcome(outcome);
                }
            }
        }
    }
    st.export_jobs = remaining;
    if !st.export_jobs.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    if finished_any {
        st.bump_revision();
        ctx.request_repaint();
    }
}

/// Follow the job an agent's `sim.solve`/`sim.converge` started: its progress while it runs, then
/// its results (already read off the window thread) or its failure. Never waits.
fn tick_command_job(st: &mut State, cur_uid: u64, cur_rev: u64, ctx: &egui::Context) {
    let Some(job) = st.command_job.clone() else { return };
    let Some(snap) = fx_engine_fea::jobs::snapshot(Some(&job.job_id)) else {
        st.command_job = None;
        st.active_progress = None;
        return;
    };
    if snap.state == fx_engine_fea::schema::SimJobState::Running {
        st.active_progress = snap.progress;
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
        return;
    }
    st.command_job = None;
    st.active_progress = None;
    match (snap.done, snap.error) {
        (Some(done), _) => {
            let Some(completed) = done.completed else { return };
            if job.session_uid != cur_uid || job.doc_revision != cur_rev {
                st.status = ResultStatus::Stale { reason: "Model changed during solve".into() };
                st.bump_revision();
                return;
            }
            let report = job
                .converge
                .then(|| serde_json::from_value::<ConvergenceReport>(done.reply.get("report").cloned().unwrap_or(Value::Null)).ok())
                .flatten();
            st.adopt_display_defaults(&completed, report.is_none());
            st.selected_study_id = Some(completed.study_id.clone());
            st.last_seen_study_id = Some(completed.study_id.clone());
            st.result_session_uid = Some(cur_uid);
            st.result_doc_revision = Some(cur_rev);
            st.result_study_id = Some(completed.study_id.clone());
            st.last_result = Some(completed);
            if let Some(report) = report {
                st.last_convergence = Some(report);
                st.last_converge_error = None;
            }
            st.status = ResultStatus::UpToDate;
            st.show_overlay = true;
            st.rebuild_overlay();
        }
        (None, Some(message)) if job.converge => {
            st.last_converge_error = Some(message);
            st.bump_revision();
        }
        (None, Some(message)) => {
            st.cached_overlay = None;
            st.result_doc_revision = None;
            st.status = ResultStatus::Failed { message, wire_error: None };
            st.bump_revision();
        }
        // Cancelled: the results on screen stay.
        (None, None) => st.bump_revision(),
    }
    ctx.request_repaint();
}

/// Poll the running design optimization: its progress while it runs, then its report or failure.
fn tick_optimize(st: &mut State, cur_uid: u64, ctx: &egui::Context) {
    let Some(progress) = st.optimize_job.as_ref().map(FeaOptimizeJob::progress) else {
        return;
    };
    if st.optimize_progress != Some(progress) {
        st.optimize_progress = Some(progress);
        st.bump_revision();
    }
    let Some(outcome) = st.optimize_job.as_mut().and_then(FeaOptimizeJob::try_poll) else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let done_job = st.optimize_job.take();
    st.optimize_progress = None;
    if let Some(done) = done_job.filter(|j| j.session_uid == cur_uid) {
        match outcome {
            Ok(report) => {
                st.optimize_report = Some(report);
                st.optimize_report_fingerprint = done.fingerprint;
                st.optimize_stale_cache = None;
                st.optimize_error = None;
            }
            Err(why) => st.optimize_error = Some(why),
        }
    }
    st.bump_revision();
    ctx.request_repaint();
}

/// Poll the running design sweep: its progress while it runs, then its report or failure.
fn tick_sweep(st: &mut State, cur_uid: u64, ctx: &egui::Context) {
    let Some(progress) = st.sweep_job.as_ref().map(FeaSweepJob::progress) else {
        return;
    };
    if st.sweep_progress != Some(progress) {
        st.sweep_progress = Some(progress);
        st.bump_revision();
    }
    let Some(outcome) = st.sweep_job.as_mut().and_then(FeaSweepJob::try_poll) else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let done_job = st.sweep_job.take();
    st.sweep_progress = None;
    if let Some(done) = done_job.filter(|j| j.session_uid == cur_uid) {
        match outcome {
            Ok(report) => {
                st.sweep_report = Some(report);
                st.sweep_report_fingerprint = done.fingerprint;
                st.sweep_stale_cache = None;
                st.sweep_error = None;
            }
            Err(why) => st.sweep_error = Some(why),
        }
    }
    st.bump_revision();
    ctx.request_repaint();
}

/// Resolve all currently selected faces in SolidCraft's shared selection model to persistent names
/// matching `solidcraft-exchange`'s `Face.name` and `Face.inferred`.
#[must_use]
pub fn picked_faces(session: &Session) -> Vec<PickedFace> {
    let Ok(world) = session.world_state() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut live: Option<Vec<fx_engine_fea::assembly::LiveBodyEntry>> = None;
    for sel in &session.selection {
        if let Sel::Face { body, index, .. } = sel
            && let Some(mb) = world.body(body.as_str())
            && let Some(face_name) = solidcraft_engine::doc::naming::face_names(mb).get(*index).cloned()
        {
            let inferred = !solidcraft_engine::doc::naming::face_name_exact(mb, *index);
            if !out.iter().any(|p: &PickedFace| p.body == *body && p.face_name == face_name) {
                let live = live.get_or_insert_with(|| fx_engine_fea::assembly::list_live_bodies(&session.doc, &session.model.state()));
                let body_key = live.iter().find(|e| e.world_name == *body).map(|e| e.key.clone());
                out.push(PickedFace { body: body.clone(), face_name, inferred, body_key });
            }
        }
    }
    out
}

/// Positive yield strength (Pa) of a single-body study's effective material, or `None` for a
/// multi-body study (whose bodies resolve their own yield strengths via `body_yields`).
pub(crate) fn study_single_yield_pa(session: &Session, study: &FeaStudy) -> Option<f64> {
    if study.is_multibody() {
        return None;
    }
    let cad = single_body_cad_material(session, study);
    fx_engine_fea::cad_material::effective_material(study, cad.as_ref()).yield_pa.filter(|y| y.is_finite() && *y > 0.0)
}

/// Yield strength of the selected single-body study's effective material.
fn active_yield_pa(st: &State, session: &Session) -> Option<f64> {
    let id = st.selected_study_id.as_deref()?;
    let study = fx_engine_fea::load_studies(&session.doc).studies.into_iter().find(|s| s.id == id)?;
    study_single_yield_pa(session, &study)
}

/// Show the viewport pins/probe and the floating Simulation panel; return command actions to
/// run via `app.run`. `project` maps display millimetres to the screen through the host's one
/// camera and excludes centers covered by host windows. `pointer_covered` also shields
/// pointer input captured by the host.
pub fn show(
    st: &mut State,
    session: &Session,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    project: &ProjectFn<'_>,
    pointer_covered: bool,
) -> Vec<(String, Value)> {
    // The card has its own layer and shrinks to fit its contents. Measure that layer
    // first so even the opening frame and a resize use its actual bounds.
    st.panel_rect = None;
    st.legend_rect = None;
    let actions = if st.open {
        panel::show_card(st, session, ui, rect)
    } else {
        st.hovered_bc_idx = None;
        st.hovered_load_idx = None;
        st.hovered_tie_idx = None;
        Vec::new()
    };
    if !st.is_overlay_valid() {
        return actions;
    }

    let painter = ui.painter_at(rect);
    let clip = painter.clip_rect();
    let card = st.panel_rect;
    let click = if (st.probe_mode || st.path_mode) && !pointer_covered && clip.is_positive() {
        ui.input(|i| if i.pointer.primary_clicked() { i.pointer.interact_pos() } else { None })
    } else {
        None
    };
    // An open card already refreshed material yields while laying out its controls.
    if card.is_none() && st.probe_mode && click.is_some_and(|at| clip.contains(at)) {
        st.refresh_yields(session);
        st.yield_pa = active_yield_pa(st, session);
    }
    let legend = pins::legend_rect(rect, card.map(|r| r.left())).filter(|_| st.cached_overlay.as_ref().is_some_and(|o| o.field_available));
    // Both snap radii can reach under cards. Test the pointer and each projected
    // center before resolving nearest nodes, marker ownership or a projected tie.
    let visible = |at| clip.is_positive() && clip.contains(at) && !card.is_some_and(|r| r.contains(at)) && !legend.is_some_and(|r| r.contains(at));
    let exposed = |p| project(p).filter(|q| visible(*q));
    if let Some(at) = click.filter(|at| visible(*at))
        && let Some(hit) = probe_at_screen_pos(st, at, &exposed)
    {
        if st.probe_mode {
            st.probe = Some(hit);
        } else {
            st.pick_path_point(hit.vertex);
        }
        ui.ctx().request_repaint();
    }
    if let Some(overlay) = &st.cached_overlay {
        let callout_project = pins::section_projection(overlay, st.section, &exposed);
        if st.show_minmax_pins && overlay.field_available {
            paint_extreme_pins(&painter, overlay, st.palette(), &callout_project);
        }
        if st.path_start.is_some() {
            paint_path(&painter, overlay, st.path_start, st.path_end, &callout_project);
        }
        if let Some(hit) = &st.probe {
            paint_probe(&painter, overlay, hit, &callout_project);
        }
        if let (Some(bounds), Some(scale)) = (legend, st.resolved_scale()) {
            let spec = pins::LegendSpec {
                overlay,
                scale: &scale,
                palette: st.palette(),
                bands: st.style.bands(),
                diagnostic: st.diagnostic_legend(overlay.quantity),
            };
            pins::paint_legend_at(&painter, bounds, &spec);
            st.legend_rect = Some(bounds);
        }
    }
    actions
}

/// Draw the active 3D result contour overlay and the setup glyphs into `GpuScene`.
pub fn draw(st: &State, sc: &mut GpuScene) {
    let valid = st.is_overlay_valid();
    if valid && let Some(overlay) = &st.cached_overlay {
        // The nominal scale decides, so the ghost does not blink as a load ramp passes zero.
        let ghost = st.effective_show_ghost() && st.deform_scale.abs() > 1e-6 && !st.is_thermal_only_result();
        let section = section_plane(overlay, st.section);
        let iso_clip = st.resolved_scale().and_then(|scale| overlay::IsoClip::of(&scale, st.palette()));
        draw_overlay(overlay, sc, DrawOptions { show_edges: st.show_wireframe, show_ghost: ghost, section, iso_clip });
        if let (Some(plane), Some(volume)) = (section.as_ref(), st.section_cap_field()) {
            let yield_mpa = st.body_yields.section_yield_mpa(overlay.bodies.len());
            let caps = overlay::section_caps(volume, overlay.quantity, overlay.deform_scale, yield_mpa, plane);
            overlay::draw_section_caps(&caps, sc);
        }
        if st.show_vectors
            && let Some(field) = st.last_result.as_ref().and_then(|r| r.surface_field.as_ref())
        {
            draw_result_vectors(sc, field, overlay, solidcraft_theme::Tokens::get());
        }
        if st.show_streamlines
            && let Some(cfd) = st.last_result.as_ref().and_then(|r| r.summary.cfd.as_ref())
        {
            draw_streamlines(sc, &cfd.streamlines, solidcraft_theme::Tokens::get(), st.streamline_phase);
        }
    }
    if st.glyphs_wanted()
        && let Some(g) = &st.glyphs
    {
        // Face highlights veil the result bands, so after solving only the hovered row's show.
        draw_setup_glyphs(g, sc, !valid);
    }
}

/// Active shader `AnalysisMode::ScalarField` while the FEA contour overlay is visible and valid
/// and plots a field the result carries.
#[must_use]
pub fn analysis_mode(st: &State) -> Option<AnalysisMode> {
    if !st.is_overlay_valid() {
        return None;
    }
    let overlay = st.cached_overlay.as_ref().filter(|o| o.field_available)?;
    let scale = resolve_scale(overlay, st.palette(), st.scale_settings(), st.body_yields.min_mpa());
    Some(scalar_field_mode(&scale, st.style, st.palette(), st.show_isolines))
}

/// Scene cache revision key while the FEA overlay or setup glyphs are drawn.
#[must_use]
pub fn scene_key(st: &State) -> Option<u64> {
    (st.is_overlay_valid() || (st.glyphs_wanted() && st.glyphs.is_some())).then(|| section_key(st.revision, st.section))
}

/// The scene key of `revision` with section `cut`: the revision itself without a cut, else
/// mixed with the plane, so moving the plane redraws even when nothing bumped the revision.
fn section_key(revision: u64, cut: SectionCut) -> u64 {
    if !cut.is_active() {
        return revision;
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (revision, cut.axis, cut.fraction.to_bits(), cut.flip).hash(&mut h);
    h.finish()
}

/// Whether the undeformed CAD body `name` should be hidden while its FEA contour overlay is drawn.
#[must_use]
pub fn hides_body(st: &State, name: &str) -> bool {
    st.is_overlay_valid() && st.cached_overlay.as_ref().is_some_and(|o| o.bodies.iter().any(|b| b == name))
}

/// Whether hovering body `name` lights only its edges, not a fill: its faces show an FEA result
/// contour, and the body-coloured hover fill drawn over them would wash the colour map out.
#[must_use]
pub fn hover_outline_only(st: &State, name: &str) -> bool {
    hides_body(st, name)
}

/// The viewport areas the Simulation card and the colour bar cover (last frame's), so the host
/// places its own notices (toasts) clear of them.
#[must_use]
pub fn covered_rects(st: &State) -> Vec<egui::Rect> {
    let card = st.panel_rect.filter(|_| st.open);
    let legend = st.legend_rect.filter(|_| st.is_overlay_valid());
    card.into_iter().chain(legend).filter(|r| r.is_finite() && r.is_positive()).collect()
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
                value: None,
                sample_index: None,
            }],
        }
    }

    pub(crate) fn sample_completed_solve(study_id: &str, body: &str) -> CompletedSolve {
        CompletedSolve {
            volume_field: None,
            study_id: study_id.to_owned(),
            body: body.to_owned(),
            bodies: vec![body.to_owned()],
            cached: false,
            staleness: StalenessKeys::default(),
            inferred_face_warnings: Vec::new(),
            summary: WireResultSummary {
                fatigue: None,
                volume_field_file: None,
                topology: None,
                drop_test: None,
                psd: None,
                cfd: None,
                nonlinear: None,
                transient_thermal: None,
                harmonic: None,
                body_summaries: Vec::new(),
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
                notes: Vec::new(),
                warnings: Vec::new(),
                surface_field_file: Some("surface_field.bin".into()),
                surface_max_von_mises_pa: 10e6,
                stress_is_nodal_averaged: true,
                worker_fingerprint: "p2:0.2.0:test:test".into(),
                mesh_quality: None,
                displacement_requires_review: None,
                stress_requires_review: false,
                stress_jump: None,
                volume_vtu_file: None,
                modal: None,
                buckling: None,
                thermal: None,
                equilibrium_force_residual_n: None,
                equilibrium_force_scale_n: None,
                moment_equilibrium_error_rel: None,
                moment_equilibrium_residual_n_m: None,
            },
            surface_field: Some(sample_surface_field()),
        }
    }

    /// Two normalised mode shapes on the sample surface: mode 1 stretches along X, mode 2 bends in Y.
    pub(crate) fn sample_modal_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |label: &str, displacements_m: Vec<[f32; 3]>| SurfaceFrame {
            label: label.into(),
            displacements_m,
            max_displacement_m: 1.0,
            fields: Vec::new(),
            value: None,
            sample_index: None,
        };
        sf.frames = vec![
            frame("Mode 1", vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.8, 0.0, 0.0]]),
            frame("Mode 2", vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [0.0, -0.5, 0.0]]),
        ];
        sf
    }

    pub(crate) fn sample_completed_modal(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        let mode = |n: usize, hz: f64, ratio: [f64; 3]| fx_fea_types::WireModeInfo {
            mode_number: n,
            frequency_hz: hz,
            eigenvalue: hz * hz,
            is_rigid_body: false,
            participation: [0.0; 3],
            effective_mass_kg: ratio,
            effective_mass_ratio: ratio,
            rotation_participation: [0.0; 3],
            rotation_effective_mass: [0.0; 3],
        };
        done.summary.max_von_mises_pa = 0.0;
        done.summary.min_safety_factor = None;
        done.summary.modal = Some(fx_fea_types::WireModalSummary {
            total_mass_kg: 0.785,
            total_mass_axis_kg: [0.785; 3],
            center_of_mass_m: [0.05, 0.005, 0.0],
            modes: vec![mode(1, 512.0, [0.6, 0.0, 0.0]), mode(2, 1430.0, [0.0, 0.7, 0.0])],
            cumulative_mass_ratio: [0.6, 0.7, 0.0],
            rigid_body_mode_count: 0,
            frequency_requires_review: Some(false),
        });
        done.surface_field = Some(sample_modal_field());
        done
    }

    /// A buckling solve: positive load factors `factors` (one normalised frame each, labelled the
    /// way the worker labels them) and reversed-load factors `negative`.
    pub(crate) fn sample_completed_buckling(study_id: &str, body: &str, factors: &[f64], negative: Vec<f64>) -> CompletedSolve {
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        done.summary.max_von_mises_pa = 0.0;
        done.summary.min_safety_factor = None;
        done.summary.buckling = Some(fx_fea_types::WireBucklingSummary {
            modes: factors.iter().enumerate().map(|(i, l)| fx_fea_types::WireBuckleModeInfo { mode_number: i + 1, load_factor: *l }).collect(),
            negative_load_factors: negative,
            shift: None,
            below_shift: None,
            conservative_warning: "Linear buckling gives an upper bound, not a safe load".into(),
            critical_stress_pa: None,
            critical_stress_to_yield: None,
            load_factor_with_yielding: None,
        });
        let mut sf = sample_modal_field();
        sf.frames.truncate(factors.len());
        for (frame, l) in sf.frames.iter_mut().zip(factors) {
            frame.label = format!("{} (λ = {l})", frame.label.replace("Mode", "Buckling Mode"));
        }
        done.surface_field = Some(sf);
        done
    }

    /// [`armed_state`] showing a fresh buckling solve with load factors `factors`.
    pub(crate) fn armed_buckling_state(session: &Session, study_id: &str, body: &str, factors: &[f64], negative: Vec<f64>) -> State {
        let mut st = armed_state(session, study_id, body);
        let done = sample_completed_buckling(study_id, body, factors, negative);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// [`armed_state`] showing a fresh modal solve: mode 1, paused at its peak.
    pub(crate) fn armed_modal_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        let done = sample_completed_modal(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// The sample surface with temperatures (20..90 °C) and heat flux (1..40 kW/m²); a pure
    /// thermal field (`stress` false) has no stress fields and no displacement.
    pub(crate) fn sample_thermal_field(stress: bool) -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let node = |name: &str, unit: &str, values: Vec<f32>| {
            let min_val = values.iter().copied().fold(f32::INFINITY, f32::min);
            let max_val = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            NamedScalarField { name: name.into(), unit: unit.into(), location: FieldLocation::Node, min_val, max_val, values }
        };
        if let Some(frame) = sf.frames.first_mut() {
            if !stress {
                frame.fields.clear();
                frame.displacements_m.clear();
                frame.max_displacement_m = 0.0;
                frame.label = "Thermal".into();
            }
            frame.fields.push(node(fx_fea_types::FIELD_TEMPERATURE, "degC", vec![20.0, 90.0, 25.0, 80.0]));
            frame.fields.push(node(fx_fea_types::FIELD_HEAT_FLUX_MAG, "W/m^2", vec![1e3, 4e4, 2e3, 3e4]));
        }
        sf
    }

    /// A thermal (`stress` false) or thermal stress solve of the sample bar.
    pub(crate) fn sample_completed_thermal(study_id: &str, body: &str, stress: bool) -> CompletedSolve {
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        done.summary.thermal = Some(fx_fea_types::WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 90.0,
            max_heat_flux_w_m2: 4e4,
            total_heat_in_w: 12.5,
            total_heat_out_w: 12.4,
            heat_balance_error_rel: 0.008,
            reference_temp_c: stress.then_some(20.0),
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(0.1),
            heat_flow_negligible: false,
            boundary_heat_flows: Vec::new(),
        });
        if !stress {
            done.summary.max_von_mises_pa = 0.0;
            done.summary.surface_max_von_mises_pa = 0.0;
            done.summary.max_displacement_m = 0.0;
            done.summary.min_safety_factor = None;
            done.summary.applied_force_n = [0.0; 3];
            done.summary.reaction_force_n = [0.0; 3];
            done.summary.strain_energy_j = 0.0;
        }
        done.surface_field = Some(sample_thermal_field(stress));
        done
    }

    pub(crate) fn armed_thermal_state(session: &Session, study_id: &str, body: &str, stress: bool) -> State {
        let mut st = armed_state(session, study_id, body);
        // The study's first results.
        st.last_result = None;
        let done = sample_completed_thermal(study_id, body, stress);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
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
            last_result: Some(Arc::new(sample_completed_solve(study_id, body))),
            ..Default::default()
        };
        st.rebuild_overlay();
        st
    }

    /// A nonlinear solve of the sample bar: four converged increments (λ 0.25 … 1), thinned to
    /// three frames (`λ = 0.25`, `λ = 0.75`, the final `λ = 1.00`). Every frame has von Mises
    /// and contact pressure; only the final one has plastic strain.
    pub(crate) fn sample_nonlinear_field() -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| {
            let min_val = values.iter().copied().fold(f32::INFINITY, f32::min);
            let max_val = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            NamedScalarField { name: name.into(), unit: unit.into(), location: FieldLocation::Node, min_val, max_val, values }
        };
        let mut sf = sample_surface_field();
        let frame = |lf: f32, last: bool| {
            let mut fields = vec![
                node(fx_fea_types::FIELD_VON_MISES_AVG, "Pa", vec![80e6 * lf, 240e6 * lf, 90e6 * lf, 200e6 * lf]),
                NamedScalarField {
                    location: FieldLocation::TriangleCorner,
                    ..node(fx_fea_types::FIELD_CONTACT_PRESSURE, "Pa", vec![0.0, 0.0, 0.0, 0.0, 20e6 * lf, 30e6 * lf])
                },
            ];
            if last {
                fields.push(node(fx_fea_types::FIELD_PLASTIC_STRAIN, "", vec![0.0, 0.012, 0.0, 0.004]));
            }
            SurfaceFrame {
                label: format!("λ = {lf:.2}"),
                displacements_m: vec![[0.0; 3], [lf * 1e-3, 0.0, 0.0], [0.0; 3], [lf * 8e-4, 0.0, 0.0]],
                max_displacement_m: lf * 1e-3,
                fields,
                value: None,
                sample_index: None,
            }
        };
        sf.frames = vec![frame(0.25, false), frame(0.75, false), frame(1.0, true)];
        sf
    }

    pub(crate) fn sample_nonlinear_summary() -> fx_fea_types::WireNonlinearSummary {
        let point = |lf: f64| fx_fea_types::WireIncrementPoint {
            load_factor: lf,
            max_displacement_m: lf * 1e-3,
            max_von_mises_pa: lf * 240e6,
            reaction_force_mag_n: lf * 1000.0,
            iterations: 3,
        };
        fx_fea_types::WireNonlinearSummary {
            nonlinear_geometry: true,
            converged_increments: 4,
            total_iterations: 13,
            cutbacks: 1,
            final_load_factor: 1.0,
            max_plastic_strain: 0.012,
            history: vec![point(0.25), point(0.5), point(0.75), point(1.0)],
            contacts: vec![fx_fea_types::WireContactSummary {
                name: "Contact 1".into(),
                closed_nodes: 30,
                open_nodes: 10,
                max_pressure_pa: 30e6,
                normal_force_n: 1000.0,
                max_penetration_m: 1e-7,
            }],
        }
    }

    pub(crate) fn sample_completed_nonlinear(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        done.summary.nonlinear = Some(sample_nonlinear_summary());
        done.summary.max_displacement_m = 1e-3;
        done.summary.max_von_mises_pa = 240e6;
        done.surface_field = Some(sample_nonlinear_field());
        done
    }

    pub(crate) fn armed_nonlinear_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_nonlinear(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    fn node_field(name: &str, unit: &str, values: Vec<f32>) -> NamedScalarField {
        let min_val = values.iter().copied().fold(f32::INFINITY, f32::min);
        let max_val = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        NamedScalarField { name: name.into(), unit: unit.into(), location: FieldLocation::Node, min_val, max_val, values }
    }

    /// A transient thermal field of the sample bar: seven solved times (0 … 60 s) thinned to
    /// three frames labelled the way the worker labels them (`t = 0.00 s`, `t = 30.00 s`,
    /// `t = 60.00 s`), warming from 20 °C; only the final frame has the heat flux.
    pub(crate) fn sample_transient_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |time: f32, hot: f32, last: bool| {
            let mut fields = vec![node_field(fx_fea_types::FIELD_TEMPERATURE, "degC", vec![20.0, hot, 20.0 + (hot - 20.0) * 0.5, hot * 0.9])];
            if last {
                fields.push(node_field(fx_fea_types::FIELD_HEAT_FLUX_MAG, "W/m^2", vec![0.0, 3e4, 1e4, 2e4]));
            }
            SurfaceFrame {
                label: format!("t = {time:.2} s"),
                displacements_m: Vec::new(),
                max_displacement_m: 0.0,
                fields,
                value: None,
                sample_index: None,
            }
        };
        sf.frames = vec![frame(0.0, 20.0, false), frame(30.0, 60.0, false), frame(60.0, 90.0, true)];
        sf
    }

    pub(crate) fn sample_transient_summary() -> fx_fea_types::WireTransientThermalSummary {
        let point = |k: u32| {
            let time = 10.0 * f64::from(k);
            fx_fea_types::WireTimeTempPoint { time_s: time, min_temperature_c: 20.0, max_temperature_c: 20.0 + time * (70.0 / 60.0) }
        };
        fx_fea_types::WireTransientThermalSummary {
            end_time_s: 60.0,
            dt_s: 10.0,
            initial_temp_c: 20.0,
            step_count: 6,
            min_temperature_c: 20.0,
            max_temperature_c: 90.0,
            history: (0..=6).map(point).collect(),
            actual_dt_s: None,
            overall_min_temperature_c: None,
            overall_max_temperature_c: None,
        }
    }

    pub(crate) fn sample_completed_transient(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = sample_completed_thermal(study_id, body, false);
        done.summary.transient_thermal = Some(sample_transient_summary());
        done.surface_field = Some(sample_transient_field());
        done
    }

    pub(crate) fn armed_transient_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_transient(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// A harmonic field of the sample bar: five swept frequencies thinned to four frames
    /// (`10.0 Hz`, `100.0 Hz`, the peak `250.0 Hz`, `500.0 Hz`), the bar's tip swinging along X.
    pub(crate) fn sample_harmonic_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |hz: f32, amp: f32| SurfaceFrame {
            label: format!("{hz:.1} Hz"),
            displacements_m: vec![[0.0; 3], [amp, 0.0, 0.0], [0.0; 3], [amp * 0.8, 0.0, 0.0]],
            max_displacement_m: amp,
            fields: vec![node_field(fx_fea_types::FIELD_DISP_MAG, "m", vec![0.0, amp, 0.0, amp * 0.8])],
            value: None,
            sample_index: None,
        };
        sf.frames = vec![frame(10.0, 1e-5), frame(100.0, 3e-5), frame(250.0, 4e-4), frame(500.0, 2e-6)];
        sf
    }

    pub(crate) fn sample_harmonic_summary() -> fx_fea_types::WireHarmonicSummary {
        let point = |hz: f64, amp: f64, phase: f64| fx_fea_types::WireHarmonicPoint { frequency_hz: hz, max_amplitude_m: amp, phase_deg: phase };
        fx_fea_types::WireHarmonicSummary {
            start_hz: 10.0,
            stop_hz: 500.0,
            damping_ratio: 0.02,
            peak_frequency_hz: 250.0,
            peak_amplitude_m: 4e-4,
            sweep: vec![
                point(10.0, 1e-5, 0.0),
                point(100.0, 3e-5, -2.0),
                point(200.0, 9e-5, -10.0),
                point(250.0, 4e-4, -90.0),
                point(500.0, 2e-6, -178.0),
            ],
        }
    }

    pub(crate) fn sample_completed_harmonic(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        done.summary.harmonic = Some(sample_harmonic_summary());
        done.summary.max_von_mises_pa = 0.0;
        done.summary.surface_max_von_mises_pa = 0.0;
        done.summary.min_safety_factor = None;
        done.summary.max_displacement_m = 4e-4;
        done.surface_field = Some(sample_harmonic_field());
        done
    }

    pub(crate) fn armed_harmonic_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_harmonic(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// A topology field of the sample bar: the uniform start and three iterations of density
    /// (`iter = k`), the final layout also carrying its von Mises stress.
    pub(crate) fn sample_topology_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |k: u32, rho: [f32; 4], last: bool| {
            let mut fields = vec![node_field(fx_fea_types::FIELD_DENSITY, "", rho.to_vec())];
            if last {
                fields.push(node_field(fx_fea_types::FIELD_VON_MISES_AVG, "Pa", vec![8e6, 12e6, 9e6, 10e6]));
            }
            SurfaceFrame {
                label: format!("iter = {k}"),
                displacements_m: Vec::new(),
                max_displacement_m: 0.0,
                fields,
                value: None,
                sample_index: None,
            }
        };
        sf.frames = vec![
            frame(0, [0.4; 4], false),
            frame(1, [0.6, 0.3, 0.5, 0.35], false),
            frame(2, [0.9, 0.1, 0.7, 0.2], false),
            frame(3, [1.0, 0.001, 0.95, 0.05], true),
        ];
        sf
    }

    pub(crate) fn sample_topology_summary() -> fx_fea_types::WireTopologySummary {
        fx_fea_types::WireTopologySummary {
            volume_fraction_target: 0.4,
            volume_fraction_achieved: 0.401,
            penalty: 3.0,
            filter_radius_m: 0.0024,
            compliance_initial_j: 2.0e-3,
            compliance_final_j: 0.8e-3,
            iterations: 3,
            converged: true,
            compliance_history_j: vec![1.4e-3, 1.0e-3, 0.8e-3],
            grey_measure: Some(0.04),
            projection_beta: Some(64.0),
            compliance_solid_j: None,
            final_shape: None,
        }
    }

    pub(crate) fn sample_completed_topology(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = sample_completed_solve(study_id, body);
        done.summary.topology = Some(sample_topology_summary());
        done.surface_field = Some(sample_topology_field());
        done
    }

    pub(crate) fn armed_topology_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_topology(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// A drop test field of the sample bar: five output times (0 … 2 ms) labelled the way the
    /// worker labels them, the bar moving down and squashing; the largest stress is in frame 2
    /// (the history's own peak is put at frame 3, so a test can tell the two apart).
    pub(crate) fn sample_drop_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |k: u32, peak_mpa: f32| {
            let dz = -1e-4 * k as f32;
            SurfaceFrame {
                label: format!("t = {:.4} s", 5e-4 * f64::from(k)),
                displacements_m: vec![[0.0, 0.0, dz]; 4],
                max_displacement_m: dz.abs(),
                fields: vec![
                    node_field(fx_fea_types::FIELD_VON_MISES_AVG, "Pa", vec![peak_mpa * 0.2e6, peak_mpa * 1e6, peak_mpa * 0.5e6, peak_mpa * 0.7e6]),
                    node_field(fx_fea_types::FIELD_DISP_MAG, "m", vec![dz.abs(); 4]),
                ],
                value: None,
                sample_index: None,
            }
        };
        sf.frames = vec![frame(0, 0.0), frame(1, 40.0), frame(2, 120.0), frame(3, 90.0), frame(4, 30.0)];
        sf
    }

    pub(crate) fn sample_drop_summary() -> fx_fea_types::WireDropSummary {
        let point = |k: u32, mpa: f64, ke: f64, ie: f64, force: f64| fx_fea_types::WireDropHistoryPoint {
            time_s: 5e-4 * f64::from(k),
            max_displacement_m: 1e-4 * f64::from(k),
            max_von_mises_pa: mpa * 1e6,
            kinetic_energy_j: ke,
            internal_energy_j: ie,
            contact_force_n: force,
        };
        fx_fea_types::WireDropSummary {
            impact_velocity_m_s: 4.43,
            duration_s: 2e-3,
            increments: 812,
            min_dt_s: 2.4e-6,
            peak_von_mises_pa: 125e6,
            peak_displacement_m: 4e-4,
            peak_contact_force_n: 5400.0,
            peak_deceleration_g: 870.0,
            energy_balance_rel: 0.012,
            history: vec![
                point(0, 0.0, 0.27, 0.0, 0.0),
                point(1, 40.0, 0.2, 0.06, 2100.0),
                point(2, 118.0, 0.05, 0.2, 5400.0),
                point(3, 125.0, 0.08, 0.18, 4100.0),
                point(4, 30.0, 0.22, 0.04, 300.0),
            ],
            launch_speed_m_s: Some(4.43),
            observed_impact_speed_m_s: Some(4.43),
            floor_contact_detected: true,
        }
    }

    pub(crate) fn sample_completed_drop(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = sample_completed_solve(study_id, body);
        done.summary.drop_test = Some(sample_drop_summary());
        done.summary.max_von_mises_pa = 125e6;
        done.summary.max_displacement_m = 4e-4;
        done.surface_field = Some(sample_drop_field());
        done
    }

    pub(crate) fn armed_drop_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_drop(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// A random vibration field of the sample bar: frame 0 the 1σ (RMS) response, frame 1 the 3σ
    /// peak (three times it).
    pub(crate) fn sample_psd_field() -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let frame = |label: &str, k: f32| SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0; 3], [0.0, 0.0, 2e-5 * k], [0.0; 3], [0.0, 0.0, 1.5e-5 * k]],
            max_displacement_m: 2e-5 * k,
            fields: vec![
                node_field(fx_fea_types::FIELD_VON_MISES_AVG, "Pa", vec![1e6 * k, 6e6 * k, 2e6 * k, 4e6 * k]),
                node_field(fx_fea_types::FIELD_DISP_MAG, "m", vec![0.0, 2e-5 * k, 0.0, 1.5e-5 * k]),
            ],
            value: None,
            sample_index: None,
        };
        sf.frames = vec![frame("1 sigma RMS", 1.0), frame("3 sigma peak", 3.0)];
        sf
    }

    pub(crate) fn sample_psd_summary() -> fx_fea_types::WirePsdSummary {
        fx_fea_types::WirePsdSummary {
            direction: [0.0, 0.0, 1.0],
            modes_used: 3,
            input_rms_g: 4.45,
            max_disp_1sigma_m: 2e-5,
            max_disp_3sigma_m: 6e-5,
            max_von_mises_1sigma_pa: 6e6,
            max_von_mises_3sigma_pa: 18e6,
            modal_frequencies_hz: vec![410.0, 1250.0, 1890.0],
            modal_rms: vec![3.1e-3, 4.0e-4, 1.2e-4],
        }
    }

    pub(crate) fn sample_completed_psd(study_id: &str, body: &str) -> CompletedSolve {
        let mut done = sample_completed_solve(study_id, body);
        done.summary.psd = Some(sample_psd_summary());
        done.summary.max_von_mises_pa = 18e6;
        done.summary.max_displacement_m = 6e-5;
        done.surface_field = Some(sample_psd_field());
        done
    }

    pub(crate) fn armed_psd_state(session: &Session, study_id: &str, body: &str) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_psd(study_id, body);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }

    /// A CFD field of the sample bar: the airflow speed and pressure at its walls, and with
    /// conjugate heat transfer (`thermal`) its temperature; the solid does not move.
    pub(crate) fn sample_cfd_field(thermal: bool) -> WireSurfaceField {
        let mut sf = sample_surface_field();
        let mut fields = vec![
            node_field(fx_fea_types::FIELD_VELOCITY_MAG, "m/s", vec![0.2, 1.4, 0.6, 1.1]),
            node_field(fx_fea_types::FIELD_PRESSURE, "Pa", vec![0.6, -0.4, 0.3, -0.1]),
        ];
        if thermal {
            fields.push(node_field(fx_fea_types::FIELD_TEMPERATURE, "degC", vec![31.0, 46.0, 35.0, 42.0]));
        }
        sf.frames =
            vec![SurfaceFrame { label: "CFD".into(), displacements_m: Vec::new(), max_displacement_m: 0.0, fields, value: None, sample_index: None }];
        sf
    }

    /// An external CFD summary: 1 m/s air past the bar along +X, two streamlines.
    pub(crate) fn sample_cfd_summary(thermal: bool) -> fx_fea_types::WireCfdSummary {
        fx_fea_types::WireCfdSummary {
            mode: fx_fea_types::WireFlowMode::External,
            grid_dims: [60, 24, 24],
            cell_size_m: 0.005,
            fluid_cells: 33_900,
            steps_run: 940,
            steady_converged: true,
            smagorinsky_enabled: None,
            max_velocity_m_s: 1.42,
            mean_inlet_pressure_pa: 0.71,
            mean_outlet_pressure_pa: 0.0,
            pressure_drop_pa: 0.71,
            drag_force_n: 0.0123,
            lift_force_n: 0.0004,
            total_force_n: [0.0123, -0.0004, 0.0],
            reynolds_number: 660.0,
            min_temperature_c: thermal.then_some(20.0),
            max_temperature_c: thermal.then_some(46.0),
            max_solid_temperature_c: thermal.then_some(46.0),
            streamlines: vec![
                fx_fea_types::WireStreamline {
                    points_m: vec![[-0.05, 0.02, 0.0], [0.0, 0.021, 0.0], [0.05, 0.022, 0.0], [0.15, 0.02, 0.0]],
                    speed_m_s: vec![1.0, 1.2, 1.42, 1.0],
                },
                fx_fea_types::WireStreamline {
                    points_m: vec![[-0.05, -0.02, 0.0], [0.05, -0.021, 0.0], [0.15, -0.02, 0.0]],
                    speed_m_s: vec![1.0, 0.4, 0.9],
                },
            ],
            convergence: None,
            fluid_conductivity_factor: None,
        }
    }

    pub(crate) fn sample_completed_cfd(study_id: &str, body: &str, thermal: bool) -> CompletedSolve {
        let mut done = sample_completed_solve(study_id, body);
        done.summary.cfd = Some(sample_cfd_summary(thermal));
        done.summary.max_von_mises_pa = 0.0;
        done.summary.surface_max_von_mises_pa = 0.0;
        done.summary.max_displacement_m = 0.0;
        done.summary.min_safety_factor = None;
        done.summary.applied_force_n = [0.0; 3];
        done.summary.reaction_force_n = [0.0; 3];
        done.summary.strain_energy_j = 0.0;
        done.surface_field = Some(sample_cfd_field(thermal));
        done
    }

    pub(crate) fn armed_cfd_state(session: &Session, study_id: &str, body: &str, thermal: bool) -> State {
        let mut st = armed_state(session, study_id, body);
        st.last_result = None;
        let done = sample_completed_cfd(study_id, body, thermal);
        st.adopt_display_defaults(&done, true);
        st.last_result = Some(Arc::new(done));
        st.rebuild_overlay();
        st
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{BAND_COUNT, ISOLINE_COUNT, build_overlay, build_overlay_for_frame};
    use crate::pins::probe_vertex;
    use crate::tests_support::{armed_buckling_state, armed_modal_state, armed_state, sample_modal_field, sample_surface_field};
    use solidcraft_viewport::ScalarPalette;

    /// Run one headless frame at time `t` that ticks the panel; whether it asked for a repaint.
    fn tick_at(st: &mut State, session: &Session, ctx: &egui::Context, t: f64) -> bool {
        let mut out = ctx.run_ui(egui::RawInput { time: Some(t), ..Default::default() }, |ui| tick(st, session, ui.ctx()));
        out.textures_delta.clear();
        out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.repaint_delay.is_zero())
    }

    /// An independent sine for the check: Taylor series after reduction into `[-π, π]`.
    fn taylor_sin(x: f64) -> f64 {
        let x = (x + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        let (mut term, mut sum) = (x, x);
        for k in 1..20 {
            term *= -x * x / f64::from((2 * k) * (2 * k + 1));
            sum += term;
        }
        sum
    }

    #[test]
    fn lut_sin_matches_sine_everywhere_and_wraps() {
        for i in 0..=4000 {
            let t = i as f32 / 1000.0 - 1.5;
            let exact = taylor_sin(std::f64::consts::TAU * f64::from(t)) as f32;
            assert!((lut_sin(t) - exact).abs() < 0.003, "lut_sin({t}) = {} vs {exact}", lut_sin(t));
        }
        assert_eq!(lut_sin(0.25), 1.0);
        assert_eq!(lut_sin(0.75), -1.0);
        assert_eq!(lut_sin(f32::NAN), 0.0);
        assert_eq!(lut_sin(f32::INFINITY), 0.0);
        assert_eq!(SIN_LUT.len(), 65);
        assert_eq!(SIN_LUT.first(), SIN_LUT.last());
    }

    #[test]
    fn signed_mode_deformation_flips_the_shape() {
        let sf = sample_modal_field();
        let up = build_overlay_for_frame(vec!["Bar".into()], &sf, FrameSel::mode(0), ResultQuantity::DisplacementMagMm, 0.002, None);
        let down = build_overlay_for_frame(vec!["Bar".into()], &sf, FrameSel::mode(0), ResultQuantity::DisplacementMagMm, -0.002, None);
        // Vertex 1 sits at x = 100 mm and moves 1 (normalised) x 0.002 m = 2 mm along X.
        assert!((up.positions_mm[1][0] - 102.0).abs() < 1e-3, "{:?}", up.positions_mm[1]);
        assert!((down.positions_mm[1][0] - 98.0).abs() < 1e-3, "{:?}", down.positions_mm[1]);
        assert!(down.deform_scale < 0.0 && up.deform_scale > 0.0);
        // The colours show the shape's size, so both swings read the same amplitude.
        assert_eq!(up.tri_values, down.tri_values);
        assert_eq!(up.field_max, 1.0);
        assert_eq!(up.quantity_label(), "Mode Amplitude");
        assert_eq!(up.unit(), "");
        // The static path keeps its clamp: a negative scale draws undeformed.
        let flat = build_overlay(vec!["Bar".into()], &sample_surface_field(), ResultQuantity::DisplacementMagMm, -5.0, None);
        assert!((flat.positions_mm[1][0] - 100.0).abs() < 1e-4);
    }

    #[test]
    fn a_modal_result_opens_paused_on_mode_one_and_switching_mode_changes_the_frame() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_modal_state(&session, "study-1", "Bar");
        assert!(st.is_mode_result() && st.is_overlay_valid());
        assert_eq!(st.quantity, ResultQuantity::DisplacementMagMm);
        assert_eq!(st.active_frame(), FrameSel::mode(0));
        assert!(!st.anim_playing);
        // Auto amplitude: 8% of the 100 mm part, drawn at the peak of the swing.
        assert!((st.deform_scale - 0.008).abs() < 1e-6, "scale {}", st.deform_scale);
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::mode(0));
        assert!((ov.positions_mm[1][0] - 108.0).abs() < 1e-3, "{:?}", ov.positions_mm[1]);

        st.set_active_mode(1);
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::mode(1));
        assert!((ov.positions_mm[1][1] - 8.0).abs() < 1e-3, "mode 2 bends in Y: {:?}", ov.positions_mm[1]);
        assert!((ov.positions_mm[1][0] - 100.0).abs() < 1e-3);

        // Out of range clamps to the last mode; the phase slider redraws while paused.
        st.set_active_mode(99);
        assert_eq!(st.active_frame(), FrameSel::mode(1));
        st.set_anim_phase(0.75);
        let ov = st.cached_overlay.clone().unwrap();
        assert!((ov.positions_mm[1][1] + 8.0).abs() < 1e-3, "the swing's far side: {:?}", ov.positions_mm[1]);
        // Stress quantities are not offered for a mode shape.
        assert!(!overlay::quantity_available(
            st.last_result.as_ref().unwrap().surface_field.as_ref().unwrap(),
            st.active_frame(),
            ResultQuantity::VonMisesAvgMpa
        ));
        // A static result ramps its load instead (only when deformed); its frame stays frame 0.
        let static_st = State { anim_playing: true, ..armed_state(&session, "study-1", "Bar") };
        assert_eq!(animation_active(&static_st), static_st.deform_scale.abs() > 1e-9);
        assert_eq!(static_st.active_frame(), FrameSel::STATIC);
        let flat = State { anim_playing: true, deform_scale: 0.0, ..armed_state(&session, "study-1", "Bar") };
        assert!(!animation_active(&flat));
    }

    #[test]
    fn the_animation_advances_only_while_playing_shown_and_valid_and_stops_on_an_edit() {
        let mut session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let ctx = egui::Context::default();
        let mut st = armed_modal_state(&session, "study-1", "Bar");
        // egui itself repaints its first two frames.
        tick_at(&mut st, &session, &ctx, 0.0);
        tick_at(&mut st, &session, &ctx, 0.01);

        // Paused: the phase holds and no repaint is asked for.
        let phase = st.anim_phase;
        assert!(!tick_at(&mut st, &session, &ctx, 0.05));
        assert_eq!(st.anim_phase, phase);

        // Playing: the phase moves by speed x dt and every frame asks for the next.
        st.set_anim_playing(true);
        assert!(tick_at(&mut st, &session, &ctx, 1.0), "the first playing frame repaints");
        assert_eq!(st.anim_phase, phase, "the first playing frame only stamps the time");
        assert!(tick_at(&mut st, &session, &ctx, 1.05));
        assert!((st.anim_phase - (phase + 0.05 * DEFAULT_ANIM_SPEED_HZ)).abs() < 1e-5, "phase {}", st.anim_phase);
        let drawn = st.cached_overlay.as_ref().unwrap().deform_scale;
        assert!((drawn - st.deform_scale * lut_sin(st.anim_phase)).abs() < 1e-7);

        // A long stall advances at most one 0.1 s step.
        let before = st.anim_phase;
        tick_at(&mut st, &session, &ctx, 60.0);
        assert!(((st.anim_phase - before).rem_euclid(1.0) - 0.1 * DEFAULT_ANIM_SPEED_HZ).abs() < 1e-5);

        // Overlay hidden: no advance, and once egui's one follow-up frame of the last request
        // has run, no repaint.
        st.show_overlay = false;
        let before = st.anim_phase;
        tick_at(&mut st, &session, &ctx, 60.05);
        assert!(!tick_at(&mut st, &session, &ctx, 60.1));
        assert_eq!(st.anim_phase, before);
        st.show_overlay = true;
        tick_at(&mut st, &session, &ctx, 61.0);

        // A document edit stops it, rewinds to mode 1 and asks for no more frames.
        st.set_active_mode(1);
        session.doc_mut().name = "Edited".into();
        tick_at(&mut st, &session, &ctx, 61.05);
        assert!(!st.anim_playing && st.active_mode_idx == 0 && st.anim_phase == 0.0);
        assert!(!animation_active(&st));
        tick_at(&mut st, &session, &ctx, 61.1);
        assert_eq!(st.anim_phase, 0.0, "no animation frames after the edit");
    }

    #[test]
    fn a_buckling_result_reuses_mode_switching_amplitude_and_labels() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_buckling_state(&session, "bk", "Bar", &[3.25, 12.5], vec![-4.0]);
        assert!(st.is_mode_result() && st.is_buckling_result() && st.is_overlay_valid());
        assert_eq!(st.mode_frame_count(), 2);
        assert_eq!(st.quantity, ResultQuantity::DisplacementMagMm);
        assert_eq!(st.active_frame(), FrameSel::mode(0));
        assert!(!st.anim_playing && st.anim_phase == PEAK_PHASE);
        // Auto amplitude: 8% of the 100 mm part.
        assert!((st.deform_scale - 0.008).abs() < 1e-6, "scale {}", st.deform_scale);
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.quantity_label(), "Mode Amplitude");
        assert_eq!(ov.unit(), "");
        assert!((ov.positions_mm[1][0] - 108.0).abs() < 1e-3, "{:?}", ov.positions_mm[1]);
        assert!(ov.max_sample.is_some() && ov.min_sample.is_some(), "MAX / MIN pins have samples");

        st.set_active_mode(1);
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::mode(1));
        assert!((ov.positions_mm[1][1] - 8.0).abs() < 1e-3, "buckling mode 2 bends in Y: {:?}", ov.positions_mm[1]);
        st.set_active_mode(7);
        assert_eq!(st.active_frame(), FrameSel::mode(1), "clamped to the last mode");
        st.set_anim_phase(0.75);
        assert!((st.cached_overlay.as_ref().unwrap().positions_mm[1][1] + 8.0).abs() < 1e-3);

        // The click probe reads the normalised mode shape.
        let hit = pins::probe_vertex(&st, 1, None).unwrap();
        assert!((hit.value - 1.0).abs() < 1e-5, "{}", hit.value);

        // Switching kind (buckling -> modal on the same study) takes the display defaults again.
        st.set_anim_playing(true);
        let modal = tests_support::sample_completed_modal("bk", "Bar");
        st.adopt_display_defaults(&modal, false);
        assert!(!st.anim_playing && st.active_mode_idx == 0);
    }

    #[test]
    fn a_tension_only_buckling_result_has_no_frames_and_never_panics_or_animates() {
        let mut session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let ctx = egui::Context::default();
        let mut st = armed_buckling_state(&session, "bk", "Bar", &[], vec![-7.5]);
        assert!(st.is_mode_result() && st.is_buckling_result());
        assert_eq!(st.mode_frame_count(), 0);
        assert_eq!(st.active_frame(), FrameSel::mode(0));
        let ov = st.cached_overlay.clone().unwrap();
        assert!(!ov.field_available, "no frame, no field");
        assert!(ov.positions_mm.iter().zip(&[[0.0f32, 0.0, 0.0], [100.0, 0.0, 0.0]]).all(|(a, b)| (a[0] - b[0]).abs() < 1e-3));
        st.set_active_mode(3);
        st.set_anim_phase(0.4);
        assert!(pins::probe_vertex(&st, 1, None).is_none_or(|h| h.value.is_finite()));
        // Playing is a no-op: no animation frames and no repaint once egui settles.
        st.set_anim_playing(true);
        assert!(!animation_active(&st));
        tick_at(&mut st, &session, &ctx, 0.0);
        tick_at(&mut st, &session, &ctx, 0.01);
        assert!(!tick_at(&mut st, &session, &ctx, 0.5));
        assert_eq!(st.anim_phase, 0.4);
        session.doc_mut().name = "Edited".into();
        tick_at(&mut st, &session, &ctx, 0.6);
        assert!(!st.anim_playing);
    }

    #[test]
    fn buckling_animation_repaints_only_while_playing() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let ctx = egui::Context::default();
        let mut st = armed_buckling_state(&session, "bk", "Bar", &[2.5, 6.0], Vec::new());
        tick_at(&mut st, &session, &ctx, 0.0);
        tick_at(&mut st, &session, &ctx, 0.01);
        let phase = st.anim_phase;
        assert!(!tick_at(&mut st, &session, &ctx, 0.05), "paused: no repaint");
        assert_eq!(st.anim_phase, phase);
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        assert!(tick_at(&mut st, &session, &ctx, 1.0));
        assert!(tick_at(&mut st, &session, &ctx, 1.05));
        assert!((st.anim_phase - (phase + 0.05 * DEFAULT_ANIM_SPEED_HZ)).rem_euclid(1.0).abs() < 1e-5, "phase {}", st.anim_phase);
        let drawn = st.cached_overlay.as_ref().unwrap().deform_scale;
        assert!((drawn - st.deform_scale * lut_sin(st.anim_phase)).abs() < 1e-7);
        st.set_anim_playing(false);
        tick_at(&mut st, &session, &ctx, 1.1);
        let held = st.anim_phase;
        assert!(!tick_at(&mut st, &session, &ctx, 1.2), "paused again: idle");
        assert_eq!(st.anim_phase, held);
    }

    #[test]
    fn buckling_readiness_needs_supports_loads_and_density_only_for_body_loads() {
        let mut study = fx_fea_types::FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "b".into(),
            name: "Column".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Buckle { modes: 4, shift: None },
        };
        assert!(study_readiness(&study, Some(7850.0)).is_err_and(|e| e.contains("support") && e.contains("load")));
        study.constraints.push(WireConstraint::Fixed { face_refs: Vec::new(), name: "Base".into(), face_names: vec!["F1:-x".into()] });
        assert!(study_readiness(&study, Some(7850.0)).is_err_and(|e| e.contains("load")), "a support alone is not enough");
        study.loads.push(WireLoad::ForceOnFaces {
            face_refs: Vec::new(),
            name: "Press".into(),
            face_names: vec!["F1:+x".into()],
            force_n: [-1000.0, 0.0, 0.0],
        });
        assert!(study_readiness(&study, None).is_ok(), "no density needed for a surface preload");
        assert!(!needs_mass(&study));
        study.loads.push(WireLoad::Gravity { name: "G".into(), acceleration_m_s2: [0.0, 0.0, -9.81] });
        assert!(needs_mass(&study));
        assert!(study_readiness(&study, None).is_err_and(|e| e.contains("density")));
        assert!(study_readiness(&study, Some(f64::NAN)).is_err());
        assert!(study_readiness(&study, Some(7850.0)).is_ok());
        study.constraints.clear();
        assert!(study_readiness(&study, Some(7850.0)).is_err());

        // StudyKind maps every analysis both ways.
        for &kind in StudyKind::ALL {
            assert_eq!(StudyKind::of(&kind.default_analysis()), kind);
            assert_eq!(StudyKind::from_index(kind.index()), kind);
        }
        assert_eq!(StudyKind::from_index(99), StudyKind::Static);
        assert_eq!(StudyKind::Buckling.default_analysis(), fx_fea_types::WireAnalysisType::Buckle { modes: 4, shift: None });
    }

    #[test]
    fn modal_readiness_needs_density_but_no_supports_or_loads() {
        let mut study = fx_fea_types::FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "m".into(),
            name: "Modal".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None },
        };
        assert!(study_readiness(&study, None).is_err_and(|e| e.contains("density")));
        assert!(study_readiness(&study, Some(0.0)).is_err());
        assert!(study_readiness(&study, Some(f64::NAN)).is_err());
        assert!(study_readiness(&study, Some(7850.0)).is_ok(), "free-free modal needs no supports or loads");
        study.analysis = fx_fea_types::WireAnalysisType::Static;
        assert!(study_readiness(&study, Some(7850.0)).is_err_and(|e| e.contains("support")));
        assert!(
            converge_selected(
                &mut armed_modal_state(&Session::new(solidcraft_engine::doc::Document::new("P")), "m", "Bar"),
                &Session::new(solidcraft_engine::doc::Document::new("P"))
            )
            .is_err()
        );
    }

    #[test]
    fn overlay_builds_a_deformed_contour_for_the_scalar_field_shader() {
        let sf = sample_surface_field();
        let ov = build_overlay(vec!["Bar".into()], &sf, ResultQuantity::VonMisesAvgMpa, 100.0, None);
        assert_eq!(ov.positions_mm.len(), 4);
        assert!((ov.positions_mm[1][0] - 100.5).abs() < 1e-4, "expected 100.5 mm deformed x, got {}", ov.positions_mm[1][0]);
        assert!((ov.undeformed_mm[1][0] - 100.0).abs() < 1e-4, "the ghost stays undeformed");
        assert_eq!(ov.undeformed_normals.len(), 4);
        assert_eq!(ov.field_max, 12.0);
        assert_eq!(ov.field_min, 8.0);
        let scale = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings::default(), None);
        match scalar_field_mode(&scale, ContourStyle::Smooth, ScalarPalette::Turbo, true) {
            AnalysisMode::ScalarField { low, high, palette, bands, isolines, over_highlight, iso_clip } => {
                assert_eq!((low, high), (8.0, 12.0));
                assert_eq!((palette, bands, isolines), (ScalarPalette::Turbo, 0, ISOLINE_COUNT));
                assert!(!over_highlight && !iso_clip);
            }
            other => panic!("expected ScalarField, got {other:?}"),
        }
    }

    #[test]
    fn analysis_mode_follows_contour_style_isolines_and_palette() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        let mode = |st: &State| match analysis_mode(st) {
            Some(AnalysisMode::ScalarField { palette, bands, isolines, .. }) => (palette, bands, isolines),
            other => panic!("expected ScalarField, got {other:?}"),
        };
        // Defaults: a smooth Turbo ramp with isolines.
        assert_eq!(st.style, ContourStyle::Smooth);
        assert_eq!(mode(&st), (ScalarPalette::Turbo, 0, ISOLINE_COUNT));
        st.style = ContourStyle::Banded;
        assert_eq!(mode(&st), (ScalarPalette::Turbo, BAND_COUNT, ISOLINE_COUNT));
        st.show_isolines = false;
        assert_eq!(mode(&st).2, 0);
        st.palette_choice = PaletteChoice::Viridis;
        assert_eq!(mode(&st).0, ScalarPalette::Viridis);
        st.palette_choice = PaletteChoice::Auto;
        st.set_quantity(ResultQuantity::DisplacementXMm);
        assert_eq!(mode(&st).0, ScalarPalette::Coolwarm, "signed components default to Coolwarm");

        // Every contour triangle carries its value; the ghost draws while deformed.
        let mut sc = GpuScene::default();
        draw(&st, &mut sc);
        assert!(!sc.tris.is_empty());
        assert_eq!(sc.glass.is_empty(), st.deform_scale.abs() <= 1e-6);
        st.deform_scale = 50.0;
        st.rebuild_overlay();
        let mut sc = GpuScene::default();
        draw(&st, &mut sc);
        assert!(!sc.glass.is_empty(), "the undeformed ghost");
        st.user_show_ghost = false;
        let mut sc = GpuScene::default();
        draw(&st, &mut sc);
        assert!(sc.glass.is_empty());
    }

    #[test]
    fn a_static_result_ramps_its_load_from_none_to_full() {
        assert!(load_ramp(0.0).abs() < 1e-6, "0°: no load");
        assert!((load_ramp(0.25) - 0.5).abs() < 2e-3, "90°: half load");
        assert!((load_ramp(0.5) - 1.0).abs() < 1e-6, "180°: full load");
        assert!((load_ramp(0.75) - 0.5).abs() < 2e-3);
        assert_eq!(load_ramp(f32::NAN), 1.0);
        assert!((0..=100).all(|i| (0.0..=1.0).contains(&load_ramp(i as f32 / 100.0))));

        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        st.deform_scale = 100.0;
        // Paused by default at full load.
        assert_eq!(st.anim_phase, STATIC_REST_PHASE);
        assert!((st.display_deform_scale() - 100.0).abs() < 1e-3);
        st.set_anim_phase(0.25);
        assert!((st.display_deform_scale() - 50.0).abs() < 0.2);
        let half = st.cached_overlay.as_ref().map(|o| o.deform_scale);
        assert!(half.is_some_and(|d| (d - 50.0).abs() < 0.2), "the overlay is rebuilt at the ramped load: {half:?}");
        st.set_anim_phase(0.0);
        assert!(st.display_deform_scale().abs() < 1e-3);
        // Playing animates a deformed static result; an undeformed one has nothing to ramp.
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        st.deform_scale = 0.0;
        assert!(!animation_active(&st));
    }

    #[test]
    fn the_safety_factor_follows_the_studys_yield_strength() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(!crate::panel::offered_quantities(&st).contains(&ResultQuantity::SafetyFactor), "no yield strength, no safety factor");
        st.body_yields = BodyYields { by_body: Vec::new(), fallback_mpa: Some(250.0) };
        assert!(crate::panel::offered_quantities(&st).contains(&ResultQuantity::SafetyFactor));
        st.set_quantity(ResultQuantity::SafetyFactor);
        let ov = st.cached_overlay.as_ref().filter(|o| o.field_available);
        // von Mises 8..12 MPa against 250 MPa: 20.8..31.3, plotted at the 15 cap.
        assert!(ov.is_some_and(|o| o.field_min == crate::overlay::SF_CAP && o.field_max == crate::overlay::SF_CAP));
        match analysis_mode(&st) {
            Some(AnalysisMode::ScalarField { low, high, palette, over_highlight, .. }) => {
                assert_eq!((low, high, palette), (1.0, 3.0, ScalarPalette::SafetyFactor));
                assert!(over_highlight, "SF < 1 glows");
            }
            other => panic!("expected ScalarField, got {other:?}"),
        }
        // A typed range does not carry over to another quantity.
        st.scale_mode = ScaleMode::Custom { low: 2.0, high: 4.0 };
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        assert_eq!(st.scale_mode, ScaleMode::Auto);
    }

    #[test]
    fn multibody_body_yields_and_safety_section_caps_withhold_mixed_or_unknown_strengths() {
        use crate::overlay::{SectionAxis, SectionCut};
        use fx_fea_types::{FeaStudyBody, WireVolumeField, WireVolumeScalar};

        let mat = |name: &str, yield_pa: Option<f64>| WireMaterial {
            name: name.into(),
            young_pa: 200e9,
            poisson: 0.3,
            density_kg_m3: Some(7850.0),
            yield_pa,
            conductivity_w_m_k: None,
            thermal_expansion_1_k: None,
            reference_temp_c: None,
            hardening_modulus_pa: None,
            specific_heat_j_kg_k: None,
        };
        let body = |name: &str, yield_pa: Option<f64>| FeaStudyBody {
            key: FeaBodyKey { definition: name.into(), occurrence_path: Vec::new() },
            label: name.into(),
            use_cad_material: false,
            material: Some(mat(name, yield_pa)),
            mesh: None,
            shell: None,
        };
        let make_study = |bodies: Vec<FeaStudyBody>| FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies,
            ties: Vec::new(),
            id: "joint".into(),
            name: "Joint".into(),
            body: "SteelBar".into(),
            material: mat("StudySteel", Some(250e6)),
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::Static,
        };

        let session = Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let mut res = crate::tests_support::sample_completed_solve("joint", "SteelBar");
        res.bodies = vec!["SteelBar".into(), "AlBar".into()];

        // Mixed-material assembly: per-body yields recorded, no cross-body fallback, volume
        // safety fill suppressed.
        let mixed_study = make_study(vec![body("SteelBar", Some(250e6)), body("AlBar", Some(50e6))]);
        let mixed = body_yields_for(&session, &mixed_study, &res);
        assert_eq!(mixed.by_body, vec![("SteelBar".into(), 250.0), ("AlBar".into(), 50.0)]);
        assert_eq!(mixed.fallback_mpa, None);
        assert_eq!(mixed.for_face("SteelBar::F1:+x"), Some(250.0));
        assert_eq!(mixed.for_face("AlBar::F2:-x"), Some(50.0));
        assert_eq!(mixed.for_face("F1:+x"), None);
        assert_eq!(mixed.section_yield_mpa(2), None);
        assert_eq!(study_single_yield_pa(&session, &mixed_study), None);

        // Partial-yield assembly: body without yield is recorded as 0.0 and never borrows the
        // other body's strength.
        let partial_study = make_study(vec![body("SteelBar", Some(250e6)), body("AlBar", None)]);
        let partial = body_yields_for(&session, &partial_study, &res);
        assert_eq!(partial.by_body, vec![("SteelBar".into(), 250.0), ("AlBar".into(), 0.0)]);
        assert_eq!(partial.fallback_mpa, None);
        assert_eq!(partial.for_face("SteelBar::F1:+x"), Some(250.0));
        assert_eq!(partial.for_face("AlBar::F2:-x"), None);
        assert_eq!(partial.section_yield_mpa(2), None);

        // Uniform-yield multi-body assembly: volume safety fill is unambiguous.
        let uniform_study = make_study(vec![body("SteelBar", Some(250e6)), body("AlBar", Some(250e6))]);
        let uniform = body_yields_for(&session, &uniform_study, &res);
        assert_eq!(uniform.section_yield_mpa(2), Some(250.0));

        // 1-body assembly keeps fallback_mpa for unqualified face names.
        let mut res_one = res.clone();
        res_one.bodies = vec!["SteelBar".into()];
        let one_body_study = make_study(vec![body("SteelBar", Some(250e6))]);
        let one_body = body_yields_for(&session, &one_body_study, &res_one);
        assert_eq!(one_body.fallback_mpa, Some(250.0));
        assert_eq!(one_body.for_face("F1:+x"), Some(250.0));

        // Drawing section caps on a 2-body volume: suppressed for mixed or partial SafetyFactor,
        // drawn for uniform SafetyFactor and for mixed VonMisesAvgMpa.
        let mut st = armed_state(&session, "joint", "SteelBar");
        if let Some(done) = st.last_result.as_mut().map(Arc::make_mut) {
            done.bodies = vec!["SteelBar".into(), "AlBar".into()];
            if let Some(sf) = done.surface_field.as_mut() {
                sf.face_names = vec!["SteelBar::F1:base".into(), "AlBar::F2:end".into()];
            }
            done.volume_field = Some(Arc::new(WireVolumeField {
                positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
                displacements_m: vec![[0.0; 3]; 4],
                tet_corners: vec![[0, 1, 2, 3]],
                fields: vec![WireVolumeScalar { name: fx_fea_types::FIELD_VON_MISES_AVG.into(), values: vec![100e6; 4] }],
            }));
        }
        st.set_section(SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false });
        let tri = solidcraft_viewport_gpu::view::TRI_SIZE;
        let drawn_tris = |st: &State| {
            let mut sc = GpuScene::default();
            draw(st, &mut sc);
            sc.tris.len() / tri
        };

        st.body_yields = mixed.clone();
        st.set_quantity(ResultQuantity::SafetyFactor);
        let mixed_sf_tris = drawn_tris(&st);

        st.body_yields = partial;
        st.rebuild_overlay();
        let partial_sf_tris = drawn_tris(&st);

        st.body_yields = uniform;
        st.rebuild_overlay();
        let uniform_sf_tris = drawn_tris(&st);

        st.body_yields = mixed;
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        let mixed_vm_tris = drawn_tris(&st);

        assert_eq!(mixed_sf_tris, partial_sf_tris, "mixed and partial safety cuts both suppress volume caps");
        assert!(uniform_sf_tris > mixed_sf_tris, "uniform multi-body safety cut draws volume cap ({uniform_sf_tris} vs {mixed_sf_tris})");
        assert!(mixed_vm_tris > mixed_sf_tris, "mixed-material stress cut still draws volume cap ({mixed_vm_tris} vs {mixed_sf_tris})");
    }

    #[test]
    fn the_section_plane_changes_the_scene_key_and_redraws_cut() {
        use crate::overlay::{SectionAxis, SectionCut};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        let off = scene_key(&st);
        assert_eq!(off, Some(st.revision), "without a cut the key is the revision");
        let mut keys = vec![off];
        let x = SectionCut { axis: SectionAxis::X, ..SectionCut::default() };
        for cut in [x, SectionCut { fraction: 0.3, ..x }, SectionCut { flip: true, fraction: 0.3, ..x }, SectionCut { axis: SectionAxis::Z, ..x }] {
            st.set_section(cut);
            let key = scene_key(&st);
            assert!(!keys.contains(&key), "{cut:?} changes the scene key");
            keys.push(key);
        }
        // Setting the same plane again changes nothing.
        let rev = st.revision;
        st.set_section(st.section);
        assert_eq!((st.revision, scene_key(&st)), (rev, keys.last().copied().flatten()));
        // Even a plane written straight into the state changes the key.
        let before = scene_key(&st);
        st.section.fraction = 0.9;
        assert_ne!(scene_key(&st), before);

        // The drawn contour stops at the plane: x <= 50 mm of the 100 mm bar.
        st.set_section(SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false });
        let mut sc = GpuScene::default();
        draw(&st, &mut sc);
        let tri = solidcraft_viewport_gpu::view::TRI_SIZE;
        let xs: Vec<f32> = sc.tris.chunks_exact(tri).map(|r| f32::from_le_bytes([r[0], r[1], r[2], r[3]])).collect();
        assert!(!xs.is_empty() && xs.iter().all(|x| *x <= 50.0 + 1e-3));
        let mut whole = GpuScene::default();
        st.set_section(SectionCut::default());
        draw(&st, &mut whole);
        assert_eq!(whole.tris.len() / tri, 6);
    }

    fn measured_bar(session: &Session) -> State {
        let mut st = armed_state(session, "study-1", "Bar");
        st.probe = probe_vertex(&st, 1, Some((0, 1)));
        st.pick_path_point(0);
        st.pick_path_point(1);
        assert_eq!(st.probe.as_ref().unwrap().value, 12.0);
        assert_eq!(st.path_samples.len(), pins::PATH_SAMPLE_COUNT);
        st
    }

    #[test]
    fn indexed_measurements_drop_when_the_surface_changes_despite_equal_counts_and_mesh_key() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let check = |edit: fn(&mut CompletedSolve)| {
            let mut st = measured_bar(&session);
            let mut next = tests_support::sample_completed_solve("study-1", "Bar");
            next.staleness.solve_hash = "changed-contact".into();
            edit(&mut next);
            st.adopt_display_defaults(&next, false);
            assert!(st.cached_overlay.is_none(), "no outline or normals from the previous surface");
            st.last_result = Some(Arc::new(next));
            st.rebuild_overlay();
            assert!(st.probe.is_none());
            assert_eq!((st.path_start, st.path_end), (None, None));
            assert!(st.path_samples.is_empty());
        };
        check(|r| r.surface_field.as_mut().unwrap().positions_m[1][0] = 0.1_f32.next_up());
        check(|r| r.surface_field.as_mut().unwrap().tri_indices[0].rotate_left(1));
        check(|r| r.surface_field.as_mut().unwrap().tri_face.swap(0, 1));
        check(|r| r.surface_field.as_mut().unwrap().face_names.swap(0, 1));
        check(|r| r.surface_field.as_mut().unwrap().element_edges[0] = [1, 2]);
        check(|r| r.bodies.push("Plate".into()));
    }

    #[test]
    fn indexed_measurements_drop_an_unfinished_path_even_after_the_overlay_was_hidden() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        st.pick_path_point(1);
        st.cached_overlay = None;
        let mut next = tests_support::sample_completed_solve("study-1", "Bar");
        next.surface_field.as_mut().unwrap().positions_m.swap(1, 2);
        st.adopt_display_defaults(&next, true);
        assert!(st.path_start.is_none());
    }

    #[test]
    fn indexed_measurements_refresh_on_an_identical_surface_with_new_values() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = measured_bar(&session);
        let mut next = tests_support::sample_completed_solve("study-1", "Bar");
        next.staleness.solve_hash = "changed-load".into();
        let frame = &mut next.surface_field.as_mut().unwrap().frames[0];
        let stress = frame.fields.iter_mut().find(|f| f.name == fx_fea_types::FIELD_VON_MISES_AVG).unwrap();
        stress.values.swap(0, 1);
        st.adopt_display_defaults(&next, true);
        st.last_result = Some(Arc::new(next));
        st.rebuild_overlay();
        let probe = st.probe.as_ref().unwrap();
        assert_eq!((probe.vertex, probe.corner, probe.value), (1, Some((0, 1)), 8.0));
        assert_eq!((st.path_start, st.path_end), (Some(0), Some(1)));
        assert_eq!((st.path_samples.first().unwrap().value, st.path_samples.last().unwrap().value), (12.0, 8.0));
    }

    #[test]
    fn the_path_samples_32_points_between_two_nodes_and_follows_the_field() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        // Path and probe take turns.
        st.set_probe_mode(true);
        st.set_path_mode(true);
        assert!(st.path_mode && !st.probe_mode);
        st.set_probe_mode(true);
        assert!(st.probe_mode && !st.path_mode);
        st.set_path_mode(true);
        assert!(st.wants_projection());

        // Point A alone samples nothing; B samples the line.
        st.pick_path_point(0);
        assert_eq!((st.path_start, st.path_end), (Some(0), None));
        assert!(st.path_samples.is_empty());
        st.pick_path_point(1);
        assert_eq!((st.path_start, st.path_end), (Some(0), Some(1)));
        let samples = st.path_samples.clone();
        assert_eq!(samples.len(), pins::PATH_SAMPLE_COUNT);
        assert_eq!(samples.len(), 32);
        assert!(samples.windows(2).all(|w| w[1].dist_mm > w[0].dist_mm), "distances rise monotonically");
        let ov = st.cached_overlay.clone().unwrap();
        let len = crate::overlay::magnitude3([ov.positions_mm[1][0] - ov.positions_mm[0][0], ov.positions_mm[1][1] - ov.positions_mm[0][1], 0.0]);
        assert_eq!(samples[0].dist_mm, 0.0);
        assert!((samples[31].dist_mm - len).abs() < 1e-4);
        assert_eq!((samples[0].vertex, samples[31].vertex), (0, 1));
        assert_eq!(samples[0].value, probe_vertex(&st, 0, None).unwrap().value, "A reads exactly what the probe reads");
        assert_eq!(samples[31].value, probe_vertex(&st, 1, None).unwrap().value, "B reads exactly what the probe reads");
        assert_eq!((samples[0].value, samples[31].value), (8.0, 12.0));

        // Another field re-samples the same line.
        st.set_quantity(ResultQuantity::PrincipalMinMpa);
        assert_eq!(st.path_samples.len(), 32);
        assert_eq!(st.path_samples[0].value, probe_vertex(&st, 0, None).unwrap().value);
        assert_eq!(st.path_samples[31].value, probe_vertex(&st, 1, None).unwrap().value);
        assert_ne!(st.path_samples[0].value, samples[0].value);

        // A third pick starts a new path at A; Clear forgets it.
        st.pick_path_point(3);
        assert_eq!((st.path_start, st.path_end), (Some(3), None));
        assert!(st.path_samples.is_empty());
        st.pick_path_point(3);
        assert_eq!(st.path_samples.len(), 32, "A = B samples one node");
        assert!(st.path_samples.iter().all(|s| s.dist_mm == 0.0 && s.vertex == 3));
        st.clear_path();
        assert!(st.path_start.is_none() && st.path_end.is_none() && st.path_samples.is_empty());

        // A node the overlay does not have drops the path instead of panicking.
        st.path_start = Some(0);
        st.path_end = Some(999);
        st.rebuild_overlay();
        assert!(st.path_start.is_none() && st.path_samples.is_empty());
    }

    #[test]
    fn hides_body_hides_every_body_of_a_multibody_result() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Block");
        if let Some(res) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            res.bodies = vec!["Block".into(), "Block (Part:2)".into()];
        }
        st.rebuild_overlay();
        assert_eq!(st.cached_overlay.as_ref().map(|o| o.bodies.clone()), Some(vec!["Block".to_owned(), "Block (Part:2)".to_owned()]));
        // Every participating body gives way to the contour; others stay.
        assert!(hides_body(&st, "Block"));
        assert!(hides_body(&st, "Block (Part:2)"));
        assert!(!hides_body(&st, "Bracket"));
        // Stale results reveal every body at once.
        st.status = ResultStatus::Stale { reason: "Edited".into() };
        assert!(!hides_body(&st, "Block"));
        assert!(!hides_body(&st, "Block (Part:2)"));
        // A single-body result still names just its body.
        st.status = ResultStatus::UpToDate;
        if let Some(res) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            res.bodies.clear();
        }
        st.rebuild_overlay();
        assert!(hides_body(&st, "Block"));
        assert!(!hides_body(&st, "Block (Part:2)"));
    }

    /// Hovering a body under a result contour lights only its edges (the body-coloured hover
    /// fill washed the colour map out); without a shown result the usual fill returns.
    #[test]
    fn hover_keeps_the_contour_colours_of_a_result_body() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(hover_outline_only(&st, "Bar"), "the contour keeps its colours under the pointer");
        assert!(!hover_outline_only(&st, "Other"), "a body without results is lit as usual");
        st.show_overlay = false;
        assert!(!hover_outline_only(&st, "Bar"), "with the overlay off the CAD body is shown and lit as usual");
        st.show_overlay = true;
        st.status = ResultStatus::Stale { reason: "Edited".into() };
        assert!(!hover_outline_only(&st, "Bar"), "stale results show the CAD body, lit as usual");
    }

    /// The toasts keep clear of the Simulation card and the colour bar while they are shown, and
    /// of nothing once they close.
    #[test]
    fn covered_rects_are_the_open_card_and_the_shown_colour_bar() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        let card = egui::Rect::from_min_max(egui::pos2(900.0, 40.0), egui::pos2(1200.0, 780.0));
        let legend = egui::Rect::from_min_max(egui::pos2(20.0, 560.0), egui::pos2(110.0, 760.0));
        st.panel_rect = Some(card);
        st.legend_rect = Some(legend);
        assert_eq!(covered_rects(&st), vec![card, legend]);
        st.open = false;
        assert_eq!(covered_rects(&st), vec![legend], "a closed card covers nothing");
        st.show_overlay = false;
        assert!(covered_rects(&st).is_empty(), "no colour bar without a shown result");
        // Hostile rectangles are never obstacles.
        st.open = true;
        st.panel_rect = Some(egui::Rect::from_min_max(egui::pos2(f32::NAN, 0.0), egui::pos2(10.0, 10.0)));
        assert!(covered_rects(&st).is_empty());
    }

    #[test]
    fn hides_body_enforces_strict_result_identity() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(hides_body(&st, "Bar"));
        assert!(!hides_body(&st, "OtherBody"));
        assert!(scene_key(&st).is_some());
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
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "study-1".into(),
            name: "Axial".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Static,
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

        // With both consumers hidden, edits must not serialize a design or spawn a checker.
        st.open = false;
        st.show_overlay = false;
        for name in ["second edit", "third edit"] {
            s1.doc_mut().name = name.into();
            tick(&mut st, &s1, &ctx);
            assert!(st.check_job.is_none() && st.check_deferred);
            assert!(matches!(st.status, ResultStatus::Stale { .. }));
            assert!(!st.is_overlay_valid());
        }
        st.open = true;
        tick(&mut st, &s1, &ctx);
        assert!(!st.check_deferred);
        assert_eq!(st.check_job.as_ref().unwrap().doc_revision, s1.doc_revision());

        // Switching to a different session clears results and sets Empty.
        let s2 = Session::new(solidcraft_engine::doc::Document::new("Part2"));
        assert_ne!(s1.uid, s2.uid);
        tick(&mut st, &s2, &ctx);
        assert_eq!(st.status, ResultStatus::Empty);
        assert!(st.last_result.is_none());
        assert!(st.cached_overlay.is_none());
        assert!(!hides_body(&st, "Bar"));
    }

    #[test]
    fn rapid_study_a_b_a_switch_never_leaves_checking_stuck_with_held_background_job() {
        let mut s = Session::new(solidcraft_engine::doc::Document::new("PartAB"));
        let make_study = |id: &str, name: &str| fx_fea_types::FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: id.into(),
            name: name.into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Static,
        };
        let payload = fx_fea_types::FeaDocumentData {
            version: fx_fea_types::STUDY_SCHEMA_VERSION,
            studies: vec![make_study("study-a", "Study A"), make_study("study-b", "Study B")],
        };
        s.doc_mut()
            .metadata
            .set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, serde_json::to_value(&payload).unwrap())
            .unwrap();

        let ctx = egui::Context::default();

        // 1. Rapid A (current UpToDate) -> B (held check job in flight) -> A (same doc_revision):
        // must drop B's check and immediately restore A to UpToDate instead of getting stuck in Checking.
        let mut st = armed_state(&s, "study-a", "Bar");
        assert_eq!(st.status, ResultStatus::UpToDate);
        assert!(hides_body(&st, "Bar"));

        // Hold B's background check deterministically in flight.
        let (_tx_b, rx_b) = std::sync::mpsc::channel();
        st.selected_study_id = Some("study-b".into());
        st.last_seen_study_id = Some("study-b".into());
        st.check_job = Some(CheckJobHandle::held(s.uid, s.doc_revision(), "study-b", rx_b));
        st.status = ResultStatus::Checking;
        tick(&mut st, &s, &ctx);
        assert_eq!(st.status, ResultStatus::Checking);
        assert_eq!(st.check_job.as_ref().map(|j| j.study_id.as_str()), Some("study-b"));
        assert!(!hides_body(&st, "Bar"));

        // Switch back to A before B finishes.
        st.selected_study_id = Some("study-a".into());
        tick(&mut st, &s, &ctx);
        assert_eq!(st.status, ResultStatus::UpToDate, "rapid A->B->A must restore current study A instead of sticking in Checking");
        assert!(st.check_job.is_none(), "B's held check job must be dropped");
        assert!(st.is_overlay_valid() && hides_body(&st, "Bar"));

        // 2. Rapid A (edited revision, no longer current) -> B (held check) -> A:
        // must drop B's check and start a fresh check job for A at the new doc_revision.
        s.doc_mut().name = "Edited PartAB".into();
        let rev2 = s.doc_revision();
        st.last_seen_doc_revision = Some(rev2);
        let (_tx_b2, rx_b2) = std::sync::mpsc::channel();
        st.selected_study_id = Some("study-b".into());
        st.last_seen_study_id = Some("study-b".into());
        st.check_job = Some(CheckJobHandle::held(s.uid, rev2, "study-b", rx_b2));
        st.status = ResultStatus::Checking;
        tick(&mut st, &s, &ctx);
        assert_eq!(st.check_job.as_ref().map(|j| j.study_id.as_str()), Some("study-b"));

        st.selected_study_id = Some("study-a".into());
        tick(&mut st, &s, &ctx);
        if st.status == ResultStatus::Checking {
            let job_a = st.check_job.as_ref().expect("stale A in Checking must have an active check_job");
            assert_eq!((job_a.study_id.as_str(), job_a.doc_revision), ("study-a", rev2));
        } else {
            assert!(st.check_job.is_none());
            assert_ne!(st.status, ResultStatus::UpToDate);
        }

        // 3. Hidden rapid A (edited) -> B -> A must preserve check_deferred so re-opening checks A.
        let mut hidden = armed_state(&s, "study-a", "Bar");
        hidden.open = false;
        hidden.show_overlay = false;
        s.doc_mut().name = "Hidden Edit".into();
        let rev3 = s.doc_revision();
        tick(&mut hidden, &s, &ctx);
        assert!(hidden.check_job.is_none() && hidden.check_deferred);
        hidden.selected_study_id = Some("study-b".into());
        tick(&mut hidden, &s, &ctx);
        assert!(hidden.check_job.is_none() && hidden.check_deferred);
        hidden.selected_study_id = Some("study-a".into());
        tick(&mut hidden, &s, &ctx);
        assert!(hidden.check_job.is_none() && hidden.check_deferred, "returning to edited A while hidden must keep check_deferred");
        hidden.open = true;
        tick(&mut hidden, &s, &ctx);
        assert!(!hidden.check_deferred);
        if hidden.status == ResultStatus::Checking {
            let job_a_open = hidden.check_job.as_ref().expect("opening panel after hidden A->B->A must check A");
            assert_eq!((job_a_open.study_id.as_str(), job_a_open.doc_revision), ("study-a", rev3));
        } else {
            assert!(hidden.check_job.is_none());
            assert_ne!(hidden.status, ResultStatus::UpToDate);
        }

        // 4. Failed / broken study A -> B (held) -> A must never falsely restore UpToDate.
        let mut failed = armed_state(&s, "study-a", "Bar");
        let (tx_fail, rx_fail) = std::sync::mpsc::channel();
        failed.check_job = Some(CheckJobHandle::held(s.uid, s.doc_revision(), "study-a", rx_fail));
        failed.status = ResultStatus::Checking;
        tx_fail.send(CheckOutcome::BrokenBc { missing_faces: vec!["F1:-x".into()] }).unwrap();
        tick(&mut failed, &s, &ctx);
        assert!(matches!(failed.status, ResultStatus::BrokenBc { .. }));

        let (_tx_b3, rx_b3) = std::sync::mpsc::channel();
        failed.selected_study_id = Some("study-b".into());
        failed.last_seen_study_id = Some("study-b".into());
        failed.check_job = Some(CheckJobHandle::held(s.uid, s.doc_revision(), "study-b", rx_b3));
        failed.status = ResultStatus::Checking;
        failed.selected_study_id = Some("study-a".into());
        tick(&mut failed, &s, &ctx);
        assert_ne!(failed.status, ResultStatus::UpToDate, "broken study A must not falsely restore UpToDate");
        if failed.status == ResultStatus::Checking {
            assert_eq!(failed.check_job.as_ref().map(|j| j.study_id.as_str()), Some("study-a"));
        }

        // 5. Orphaned Checking with no active check_job (e.g. after cancelling an interrupting solve) self-heals.
        let mut orphaned = armed_state(&s, "study-a", "Bar");
        orphaned.status = ResultStatus::Checking;
        orphaned.check_job = None;
        tick(&mut orphaned, &s, &ctx);
        if orphaned.status == ResultStatus::Checking {
            assert_eq!(orphaned.check_job.as_ref().map(|j| j.study_id.as_str()), Some("study-a"));
        } else {
            assert!(orphaned.check_job.is_none());
        }
    }

    #[test]
    fn switching_design_tabs_drops_the_section_plane_and_pickers() {
        use crate::overlay::{SectionAxis, SectionCut};
        let s1 = Session::new(solidcraft_engine::doc::Document::new("Part1"));
        let mut st = armed_state(&s1, "study-1", "Bar");
        let ctx = egui::Context::default();
        st.set_section(SectionCut { axis: SectionAxis::Y, fraction: 0.5, flip: true });
        st.set_probe_mode(true);
        st.path_start = Some(1);
        st.hovered_bc_idx = Some(0);
        tick(&mut st, &s1, &ctx);
        assert_eq!(st.section.axis, SectionAxis::Y, "the same tab keeps its plane");

        let s2 = Session::new(solidcraft_engine::doc::Document::new("Part2"));
        tick(&mut st, &s2, &ctx);
        assert_eq!(st.section, SectionCut::default());
        assert_eq!(st.section.axis, SectionAxis::Off, "another tab never inherits the old cut");
        assert!(!st.probe_mode && !st.path_mode && st.probe.is_none());
        assert!(st.path_start.is_none() && st.path_samples.is_empty());
        assert!(st.hovered_bc_idx.is_none());
    }

    fn report(study_id: &str, verdict: fx_fea_types::ConvergenceVerdict, withheld: bool) -> ConvergenceReport {
        ConvergenceReport {
            study_id: study_id.into(),
            body: "Bar".into(),
            tracked_target: None,
            impact: None,
            levels: [("Coarse", 0.02, 1), ("Medium", 0.01, 2), ("Fine", 0.005, 4)]
                .into_iter()
                .map(|(label, target_size_m, element_count)| fx_fea_types::ConvergenceLevel {
                    label: label.into(),
                    target_size_m,
                    element_count,
                    node_count: element_count * 2 + 2,
                    dof_count: (element_count * 2 + 2) * 3,
                    max_displacement_m: 5e-6,
                    tracked_von_mises_pa: 12e6,
                    global_max_von_mises_pa: 12e6,
                    max_unaveraged_von_mises_pa: 13e6,
                    stress_jump_rel: 0.01,
                    min_scaled_jacobian: 0.8,
                    solve_hash: if label == "Fine" { String::new() } else { label.into() },
                    elapsed_ms: 1,
                    warnings: Vec::new(),
                    stress_requires_review: false,
                    displacement_requires_review: None,
                })
                .collect(),
            disp_change_rel: 0.001,
            stress_change_rel: if withheld { 0.3 } else { 0.01 },
            verdict,
            safety_factor_withheld: withheld,
            safety_factor: (!withheld).then_some(19.5),
            explanation: "test".into(),
        }
    }

    #[test]
    fn unresolved_and_unavailable_strength_remove_existing_fatigue_and_safety_overlays() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "s", "Bar");
        st.body_yields.fallback_mpa = Some(250.0);
        st.last_result = Some(Arc::new(fatigue_solve("s", "Bar")));
        st.set_quantity(ResultQuantity::FatigueLogLife);
        st.probe = probe_vertex(&st, 1, None);
        assert!(st.probe.as_ref().unwrap().readout.fatigue_log_life.is_some());
        st.last_convergence = Some(report("s", fx_fea_types::ConvergenceVerdict::Refining, true));
        st.rebuild_overlay();
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Withheld);
        assert!(st.probe.as_ref().unwrap().readout.fatigue_log_life.is_none());
        assert!(st.probe.as_ref().unwrap().readout.safety_factor.is_none());
        assert_eq!(st.cached_overlay.as_ref().unwrap().quantity, ResultQuantity::VonMisesAvgMpa);
        assert!(!panel::offered_quantities(&st).iter().any(|q| q.is_fatigue() || *q == ResultQuantity::SafetyFactor));

        st.last_convergence = Some(report("s", fx_fea_types::ConvergenceVerdict::Converged, false));
        st.set_quantity(ResultQuantity::SafetyFactor);
        assert_eq!(st.cached_overlay.as_ref().unwrap().quantity, ResultQuantity::SafetyFactor);
        assert!(!st.diagnostic_legend(ResultQuantity::SafetyFactor));
        Arc::make_mut(st.last_result.as_mut().unwrap()).summary.min_safety_factor = None;
        st.rebuild_overlay();
        assert_eq!(st.cached_overlay.as_ref().unwrap().quantity, ResultQuantity::VonMisesAvgMpa);
        assert!(st.diagnostic_legend(ResultQuantity::VonMisesAvgMpa));
        assert!(!panel::offered_quantities(&st).iter().any(|q| q.is_fatigue() || *q == ResultQuantity::SafetyFactor));
    }

    #[test]
    fn impact_refines_the_whole_event_without_a_probe_or_local_factor() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = crate::tests_support::armed_drop_state(&session, "s", "Bar");
        st.body_yields.fallback_mpa = Some(250.0);
        st.probe = probe_vertex(&st, 1, None);
        assert!(st.probe_point_m().is_some());
        let study = study_of(WireAnalysisType::drop_test_default());
        assert!(session_readiness(&session, &study).is_ok());
        let request = convergence_request(&st, &study);
        assert!(request.probe_point_m.is_none() && request.face_name.is_none());
        assert_eq!(convergence_request(&st, &study_of(WireAnalysisType::Static)).probe_point_m, st.probe_point_m());
        for cached in [false, true] {
            Arc::make_mut(st.last_result.as_mut().unwrap()).cached = cached;
            st.set_quantity(ResultQuantity::SafetyFactor);
            assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Withheld);
            assert_eq!(st.cached_overlay.as_ref().unwrap().quantity, ResultQuantity::VonMisesAvgMpa);
            assert!(st.diagnostic_legend(st.drawn_quantity()));
            assert!(!panel::offered_quantities(&st).contains(&ResultQuantity::SafetyFactor));
            let probe = &st.probe.as_ref().unwrap().readout;
            assert!(probe.safety_factor.is_none() && probe.von_mises_avg_mpa.is_some());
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
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Value(20.8), "a local factor must never replace the whole-model minimum");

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
    fn synchronous_convergence_preserves_both_materials_warnings_and_real_cache_state_for_export() {
        let mut session = solidcraft_engine_app::session();
        for (name, x) in [("Bar", 0), ("Pin", 20)] {
            session.execute("solid.box", &serde_json::json!({"length":10, "width":10, "height":10, "corner":[x,0,0], "body_name":name})).unwrap();
        }
        let body = |name: &str, strength: f64| {
            serde_json::json!({
                "key":{"definition":name, "occurrence_path":[]}, "label":name, "use_cad_material":false,
                "material":{"name":name,"young_pa":70e9,"poisson":0.33,"density_kg_m3":2700.0,"yield_pa":strength}
            })
        };
        session
            .execute(
                "sim.study.create",
                &serde_json::json!({
                    "id":"s","name":"Drop","analysis":{"kind":"drop_test"},"bodies":[body("Bar",250e6),body("Pin",58e6)]
                }),
            )
            .unwrap();
        let done = crate::tests_support::sample_completed_drop("s", "Bar");
        for cached in [false, true] {
            let mut st = State::default();
            let reply = serde_json::json!({
                "study_id": "s", "body": "Bar", "bodies": ["Bar", "Pin"], "cached": cached,
                "inferred_face_warnings": ["Check the binding"],
                "report": report("s", fx_fea_types::ConvergenceVerdict::Refining, true),
                "fine_summary": done.summary, "staleness": done.staleness,
            });
            load_converge_result(&mut st, &session, &reply);
            let ExportTask::Html(task) = build_report_export_task(&st, &session, None).unwrap() else { panic!("expected HTML task") };
            assert_eq!(task.completed.cached, cached);
            assert_eq!(task.completed.bodies, ["Bar", "Pin"]);
            assert_eq!(task.completed.inferred_face_warnings, ["Check the binding"]);
            assert_eq!(task.body_materials.len(), 2);
            assert_eq!(task.body_materials[0].1.yield_pa, Some(250e6));
            assert_eq!(task.body_materials[1].1.yield_pa, Some(58e6));
            assert!(task.convergence.is_some());
        }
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
        let mut flagged = reply;
        flagged["fatigue_withheld"] = serde_json::json!(true);
        flagged["diagnostic_fatigue"] = serde_json::json!({
            "load_ratio": -1.0, "mean_stress": "goodman", "min_life_cycles": 1e9, "max_damage": 0.0,
            "min_fatigue_sf": 2.0, "design_cycles": 1e6, "infinite_life": true,
            "cycle": {"max_von_mises_pa":260e6, "exceeds_yield":true, "reaches_ultimate":false, "requires_review":true}
        });
        load_converge_result(&mut st, &session, &flagged);
        assert!(st.last_result.as_ref().unwrap().summary.fatigue.is_none());
        flagged["report"] = serde_json::json!(report("study-1", fx_fea_types::ConvergenceVerdict::Converged, false));
        load_converge_result(&mut st, &session, &flagged);
        let f = st.last_result.as_ref().unwrap().summary.fatigue.as_ref().unwrap();
        assert!(panel::fatigue_result_lines(f).iter().all(|(_, warn)| *warn));
        flagged["diagnostic_fatigue"]["cycle"] = serde_json::Value::Null;
        load_converge_result(&mut st, &session, &flagged);
        assert!(st.last_result.as_ref().unwrap().summary.fatigue.is_none());
    }

    #[test]
    fn a_flagged_cycle_marks_only_the_fatigue_maps_on_a_converged_static_mesh() {
        use fx_fea_types::{FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_SF, FieldLocation, NamedScalarField};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let done = fatigue_solve("s", "Bar");
        let mut fields = done.surface_field.unwrap();
        for name in [FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_SF] {
            fields.frames[0].fields.push(NamedScalarField {
                name: name.into(),
                unit: "".into(),
                location: FieldLocation::Node,
                min_val: 0.5,
                max_val: 2.0,
                values: vec![0.5, 1.0, 1.5, 2.0],
            });
        }
        let reply = serde_json::json!({
            "study_id":"s", "body":"Bar", "cached":true, "fine_summary":done.summary, "staleness":done.staleness,
            "report":report("s", fx_fea_types::ConvergenceVerdict::Converged, false),
            "fatigue_withheld":true,
            "diagnostic_fatigue":{
                "load_ratio":-1.0, "mean_stress":"goodman", "min_life_cycles":1e9, "max_damage":0.0,
                "min_fatigue_sf":2.0, "design_cycles":1e6, "infinite_life":true,
                "cycle":{"max_von_mises_pa":150e6, "exceeds_yield":false, "reaches_ultimate":false, "requires_review":true}
            }
        });
        let mut st = State::default();
        load_converge_result(&mut st, &session, &reply);
        let result = Arc::make_mut(st.last_result.as_mut().unwrap());
        assert!(result.cached && result.summary.fatigue.is_some());
        // Supply the same nodal fields a cache hit restores, without a filesystem cache.
        result.surface_field = Some(fields);
        st.body_yields.fallback_mpa = Some(250.0);
        st.rebuild_overlay();
        assert_eq!(headline_safety_factor(&st), HeadlineSafetyFactor::Value(20.8));
        for q in [
            ResultQuantity::FatigueLogLife,
            ResultQuantity::FatigueDamage,
            ResultQuantity::FatigueSf,
            ResultQuantity::SafetyFactor,
            ResultQuantity::VonMisesAvgMpa,
        ] {
            st.set_quantity(q);
            let overlay = st.cached_overlay.as_ref().unwrap();
            assert!(overlay.field_available && overlay.quantity == q);
            assert_eq!(st.diagnostic_legend(overlay.quantity), q.is_fatigue());
        }

        // The same map is qualified with a checked cycle. A missing cycle or summary
        // gives the cached map no basis for claiming that qualification.
        st.set_quantity(ResultQuantity::FatigueLogLife);
        fn fatigue(st: &mut State) -> &mut Option<fx_fea_types::WireFatigueSummary> {
            &mut Arc::make_mut(st.last_result.as_mut().unwrap()).summary.fatigue
        }
        fatigue(&mut st).as_mut().unwrap().cycle.as_mut().unwrap().requires_review = false;
        assert!(!st.diagnostic_legend(st.drawn_quantity()));
        fatigue(&mut st).as_mut().unwrap().cycle = None;
        assert!(st.diagnostic_legend(st.drawn_quantity()));
        *fatigue(&mut st) = None;
        assert!(st.diagnostic_legend(st.drawn_quantity()));
        assert!(!st.diagnostic_legend(ResultQuantity::SafetyFactor));
    }

    #[test]
    fn thermal_results_default_to_temperature_without_deformation_and_offer_thermal_fields() {
        use crate::tests_support::{armed_thermal_state, sample_completed_solve, sample_completed_thermal};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));

        // A pure thermal solve: Temperature on screen, no deformation, only thermal chips.
        let mut st = armed_thermal_state(&session, "heat", "Bar", false);
        assert!(st.is_thermal_only_result() && st.has_thermal_result());
        assert_eq!(st.quantity, ResultQuantity::TemperatureC);
        assert_eq!(st.deform_scale, 0.0);
        let ov = st.cached_overlay.clone().unwrap();
        assert!(ov.field_available);
        assert_eq!((ov.field_min, ov.field_max), (20.0, 90.0), "temperatures plot in °C as they come");
        assert_eq!(ov.unit(), "°C");
        assert_eq!(panel::offered_quantities(&st), [ResultQuantity::TemperatureC, ResultQuantity::HeatFluxWm2]);

        // Heat flux plots in W/m².
        st.quantity = ResultQuantity::HeatFluxWm2;
        st.rebuild_overlay();
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!((ov.field_min, ov.field_max, ov.unit()), (1e3, 4e4, "W/m²"));
        // A re-solve of the same thermal study keeps the chosen thermal field.
        st.adopt_display_defaults(&sample_completed_thermal("heat", "Bar", false), false);
        assert_eq!(st.quantity, ResultQuantity::HeatFluxWm2);
        // Stress is not in a pure thermal result.
        assert!(!overlay::quantity_available(
            st.last_result.as_ref().unwrap().surface_field.as_ref().unwrap(),
            FrameSel::STATIC,
            ResultQuantity::VonMisesAvgMpa
        ));

        // A thermal stress solve: stress by default with the deformation on, and every field offered.
        let mut st = armed_thermal_state(&session, "ts", "Bar", true);
        assert!(!st.is_thermal_only_result() && st.has_thermal_result());
        assert_eq!(st.quantity, ResultQuantity::VonMisesAvgMpa);
        assert!(st.deform_scale > 0.0);
        st.body_yields = BodyYields { by_body: Vec::new(), fallback_mpa: Some(250.0) };
        // Every quantity but the nonlinear and fatigue ones (not in this result).
        let linear: Vec<ResultQuantity> = ResultQuantity::ALL.iter().copied().filter(|q| !q.is_field_gated()).collect();
        assert_eq!(panel::offered_quantities(&st), linear);
        for &q in &linear {
            st.quantity = q;
            st.rebuild_overlay();
            assert!(st.cached_overlay.as_ref().is_some_and(|o| o.field_available), "{q:?} is in a thermal stress result");
        }

        // Switching to a static result leaves the thermal field for von Mises and hides thermal chips.
        st.quantity = ResultQuantity::TemperatureC;
        let done = sample_completed_solve("ts", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!(st.quantity, ResultQuantity::VonMisesAvgMpa);
        assert!(panel::offered_quantities(&st).iter().all(|q| q.is_structural()));

        // From a static result to a pure thermal one of the same study: Temperature, no deformation.
        let done = sample_completed_thermal("ts", "Bar", false);
        st.adopt_display_defaults(&done, false);
        assert_eq!((st.quantity, st.deform_scale), (ResultQuantity::TemperatureC, 0.0));
    }

    #[test]
    fn thermal_studies_are_ready_with_a_heat_sink_and_thermal_stress_needs_a_support() {
        let mut study = FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "t".into(),
            name: "Heat".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: Some(50.0),
                thermal_expansion_1_k: Some(12e-6),
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::Thermal,
        };
        study.loads = vec![WireLoad::HeatFlux { name: "In".into(), face_names: vec!["F1:+x".into()], face_refs: Vec::new(), flux_w_m2: 1e4 }];
        assert!(study_readiness(&study, None).unwrap_err().contains("fixed temperature or a convection"));
        study.loads.push(WireLoad::Convection {
            name: "Air".into(),
            face_names: vec!["F1:+y".into()],
            face_refs: Vec::new(),
            film_w_m2_k: 25.0,
            ambient_temp_c: 20.0,
        });
        assert!(has_heat_sink(&study));
        assert!(study_readiness(&study, None).is_ok(), "a pure thermal study needs no support and no density");

        study.analysis = WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        assert!(study_readiness(&study, None).unwrap_err().contains("support"));
        study.constraints.push(WireConstraint::Temperature {
            name: "Hot".into(),
            face_names: vec!["F1:-x".into()],
            face_refs: Vec::new(),
            temperature_c: 100.0,
        });
        assert!(study_readiness(&study, None).is_err(), "a fixed temperature is not a support");
        study.constraints.push(WireConstraint::Fixed { name: "Base".into(), face_names: vec!["F1:-x".into()], face_refs: Vec::new() });
        assert!(study_readiness(&study, None).is_ok(), "the thermal expansion is the load: no mechanical load needed");

        // A static study does not count thermal items as its supports and loads.
        study.analysis = WireAnalysisType::Static;
        assert!(study_readiness(&study, None).is_err());
        study.loads.push(WireLoad::Pressure { name: "P".into(), face_names: vec!["F1:+x".into()], face_refs: Vec::new(), pressure_pa: 1e6 });
        assert!(study_readiness(&study, None).is_ok());

        // Every kind's default analysis maps back, and the thermal kinds say so.
        assert_eq!(StudyKind::of(&StudyKind::ThermalStress.default_analysis()), StudyKind::ThermalStress);
        assert_eq!(StudyKind::ThermalStress.default_analysis(), WireAnalysisType::ThermalStress { reference_temp_c: 20.0 });
        assert!(StudyKind::Thermal.uses_thermal() && StudyKind::ThermalStress.uses_thermal() && !StudyKind::Static.uses_thermal());
    }

    // ----- Phase 4A: nonlinear static results -----

    #[test]
    fn study_kinds_include_nonlinear_and_its_readiness_needs_supports_and_loads() {
        // Nonlinear joined as the sixth of what is now twelve kinds (CFD is the twelfth).
        assert_eq!(StudyKind::ALL.len(), 12);
        for (i, &k) in StudyKind::ALL.iter().enumerate() {
            assert_eq!((k.index(), StudyKind::from_index(i)), (i, k));
            assert_eq!(StudyKind::of(&k.default_analysis()), k);
        }
        assert_eq!(StudyKind::Nonlinear.default_analysis(), WireAnalysisType::nonlinear_default());
        assert!(!StudyKind::Nonlinear.uses_thermal());
        let mut study = FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "nl".into(),
            name: "Clip".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: Some(1e9),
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
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::nonlinear_default(),
        };
        assert!(study_readiness(&study, None).is_err());
        study.constraints = vec![fx_fea_types::WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp".into(), face_names: vec!["F1".into()] }];
        assert!(study_readiness(&study, None).is_err(), "a support alone is not enough");
        study.loads = vec![fx_fea_types::WireLoad::ForceOnFaces {
            face_refs: Vec::new(),
            name: "Push".into(),
            face_names: vec!["F2".into()],
            force_n: [0.0, 0.0, -9.0],
        }];
        assert!(study_readiness(&study, None).is_ok(), "no density needed");
        study.contacts = vec![fx_fea_types::WireContact {
            name: "C".into(),
            main: vec![fx_fea_types::WireFaceRef { body: 0, face: "F1".into() }],
            secondary: vec![fx_fea_types::WireFaceRef { body: 1, face: "F2".into() }],
            friction: 0.0,
            penalty_scale: None,
        }];
        assert!(study_readiness(&study, None).is_err(), "contact pairs need two bodies");
    }

    #[test]
    fn increment_frames_map_to_history_points_by_load_factor() {
        use crate::tests_support::{sample_nonlinear_field, sample_nonlinear_summary};
        let sf = sample_nonlinear_field();
        let history = sample_nonlinear_summary().history;
        // Thinned frames: λ 0.25, 0.75 and the final state.
        assert_eq!((0..3).map(|k| history_index_of_frame(&sf, &history, k)).collect::<Vec<_>>(), [Some(0), Some(2), Some(3)]);
        assert_eq!(history_index_of_frame(&sf, &history, 3), None);
        assert_eq!(history_index_of_frame(&sf, &[], 0), None);
        // Equal counts pair one to one; an unlabelled frame is placed by position.
        assert_eq!(history_index_of_frame(&sf, &history[..3], 1), Some(1));
        let mut bare = sf.clone();
        bare.frames[1].label = "Increment".into();
        assert_eq!(history_index_of_frame(&bare, &history, 1), Some(1));
        assert_eq!(frame_load_factor("λ = 0.75"), Some(0.75));
        assert_eq!(frame_load_factor(" λ=1"), Some(1.0));
        for bad in ["Static", "λ = ", "λ = NaN", "λ = inf", ""] {
            assert_eq!(frame_load_factor(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_nonlinear_result_opens_paused_on_its_final_increment_and_scrubs_through_the_rest() {
        use crate::tests_support::{armed_nonlinear_state, sample_completed_nonlinear};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_nonlinear_state(&session, "nl", "Bar");
        assert!(st.is_nonlinear_result() && !st.is_mode_result() && !st.is_load_ramp_result() && st.is_animatable_result());
        assert_eq!(st.quantity, ResultQuantity::VonMisesAvgMpa);
        assert!(!st.anim_playing);
        assert_eq!((st.active_increment, st.increment_frame_count(), st.active_increment_idx()), (None, 3, 2));
        assert_eq!(st.active_frame(), FrameSel::increment(2));
        assert_eq!(st.active_history_index(), Some(3));
        let sf = sample_completed_nonlinear("nl", "Bar").surface_field.unwrap();
        let auto = overlay::auto_deform_scale_physical(&sf, 2);
        assert!(auto > 0.0 && (st.deform_scale - auto).abs() < 1e-6, "{} vs {auto}", st.deform_scale);
        assert!((st.auto_deform_scale_now() - auto).abs() < 1e-6);
        // No load ramp: the real increments are the history, so the phase never scales the shape.
        st.set_anim_phase(0.0);
        assert_eq!(st.display_deform_scale(), st.deform_scale);
        assert_eq!(st.cached_overlay.as_ref().map(|o| o.frame), Some(FrameSel::increment(2)));

        // Scrub to the first frame: its own displacement (a quarter of the final) and stress.
        let tip_final = st.cached_overlay.as_ref().unwrap().positions_mm[1][0];
        st.set_active_increment(0);
        assert_eq!((st.active_increment, st.active_history_index()), (Some(0), Some(0)));
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::increment(0));
        let stretch = |x: f32| x - 100.0;
        assert!((stretch(ov.positions_mm[1][0]) - stretch(tip_final) * 0.25).abs() < 1e-3, "{:?} vs {tip_final}", ov.positions_mm[1]);
        assert!((ov.field_max - 60.0).abs() < 1e-3, "von Mises at λ = 0.25: {}", ov.field_max);
        // Past the end clamps to (and stores) the final increment.
        st.set_active_increment(99);
        assert_eq!((st.active_increment, st.active_increment_idx()), (None, 2));

        // Plastic strain and contact pressure are offered; a static result offers neither.
        let offered = panel::offered_quantities(&st);
        assert!(offered.contains(&ResultQuantity::PlasticStrain) && offered.contains(&ResultQuantity::ContactPressure));
        st.quantity = ResultQuantity::PlasticStrain;
        st.rebuild_overlay();
        let ov = st.cached_overlay.clone().unwrap();
        assert!(ov.field_available);
        assert!((ov.field_max - 1.2).abs() < 1e-4, "PEEQ plots in % : {}", ov.field_max);
        assert_eq!(ov.unit(), "%");
        // An earlier frame lacks plastic strain: von Mises draws instead, and the choice is kept.
        st.set_active_increment(1);
        assert_eq!((st.quantity, st.drawn_quantity()), (ResultQuantity::PlasticStrain, ResultQuantity::VonMisesAvgMpa));
        assert!(st.cached_overlay.as_ref().is_some_and(|o| o.quantity == ResultQuantity::VonMisesAvgMpa && o.field_available));
        st.quantity = ResultQuantity::ContactPressure;
        st.rebuild_overlay();
        let ov = st.cached_overlay.clone().unwrap();
        assert!((ov.field_max - 22.5).abs() < 1e-3, "contact pressure in MPa at λ = 0.75: {}", ov.field_max);
        assert!(armed_state(&session, "s", "Bar").last_result.is_some());
        let plain = armed_state(&session, "s", "Bar");
        assert!(panel::offered_quantities(&plain).iter().all(|q| !q.is_nonlinear()));

        // A re-solve of the same study keeps the chosen increment; a fresh one opens on the final.
        st.adopt_display_defaults(&sample_completed_nonlinear("nl", "Bar"), false);
        assert_eq!(st.active_increment, Some(1));
        st.adopt_display_defaults(&sample_completed_nonlinear("nl", "Bar"), true);
        assert_eq!(st.active_increment, None);

        // Moving on to a static result drops the nonlinear quantity and the increment.
        st.quantity = ResultQuantity::PlasticStrain;
        st.set_active_increment(0);
        let done = crate::tests_support::sample_completed_solve("nl", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!((st.quantity, st.active_increment), (ResultQuantity::VonMisesAvgMpa, None));
        assert_eq!(st.active_frame(), FrameSel::STATIC);
    }

    #[test]
    fn the_increment_playback_steps_whole_increments_and_loops() {
        use crate::tests_support::armed_nonlinear_state;
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_nonlinear_state(&session, "nl", "Bar");
        assert!(!animation_active(&st));
        st.anim_playing = true;
        assert!(animation_active(&st));
        // Half a step: nothing redraws; the second half wraps the final increment to the first.
        step_increments(&mut st, 0.5);
        assert_eq!(st.active_increment_idx(), 2);
        step_increments(&mut st, 0.5);
        assert_eq!(st.active_increment_idx(), 0);
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 1);
        step_increments(&mut st, 4.0);
        assert_eq!(st.active_increment_idx(), 2, "steps wrap modulo the frame count");
        for hostile in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            step_increments(&mut st, hostile);
            assert_eq!(st.active_increment_idx(), 2);
        }
        // Driven by the animation clock, it keeps moving while playing and visible.
        let ctx = egui::Context::default();
        let before = st.active_increment_idx();
        let mut moved = false;
        for i in 0..12 {
            tick_at(&mut st, &session, &ctx, f64::from(i) * 0.25);
            moved |= st.active_increment_idx() != before;
        }
        assert!(moved, "playback advances the increment");
        // A single-frame nonlinear result has nothing to play.
        if let Some(sf) = st.last_result.as_mut().map(std::sync::Arc::make_mut).and_then(|r| r.surface_field.as_mut()) {
            sf.frames.drain(..2);
        }
        assert_eq!(st.increment_frame_count(), 1);
        assert!(!animation_active(&st) && !st.is_animatable_result());
    }

    // ----- Phase 4C: transient thermal and harmonic results -----

    fn study_of(analysis: WireAnalysisType) -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "s".into(),
            name: "Plate".into(),
            body: "Bar".into(),
            material: fx_fea_types::WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: Some(896.0),
                name: "Aluminum".into(),
                young_pa: 69e9,
                poisson: 0.33,
                density_kg_m3: Some(2700.0),
                yield_pa: None,
                conductivity_w_m_k: Some(167.0),
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: fx_fea_types::WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: fx_fea_types::WireLimits::default(),
            use_cad_material: false,
            analysis,
        }
    }

    #[test]
    fn study_kinds_include_transient_and_harmonic_with_their_readiness() {
        assert_eq!(StudyKind::TransientThermal.index(), 6);
        assert_eq!(StudyKind::Harmonic.index(), 7);
        assert_eq!(
            StudyKind::TransientThermal.default_analysis(),
            WireAnalysisType::TransientThermal { end_time_s: 600.0, dt_s: 10.0, initial_temp_c: 20.0, theta: 1.0 }
        );
        assert_eq!(
            StudyKind::Harmonic.default_analysis(),
            WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 1000.0, points: 25, damping_ratio: 0.02, log_spacing: false }
        );
        assert!(StudyKind::TransientThermal.uses_thermal() && !StudyKind::Harmonic.uses_thermal());
        assert!(!StudyKind::TransientThermal.default_analysis().uses_structural() && StudyKind::Harmonic.default_analysis().uses_structural());

        // Transient: a thermal condition (no sink needed: heat generation alone warms the part), then a density.
        let mut study = study_of(StudyKind::TransientThermal.default_analysis());
        let err = study_readiness(&study, Some(2700.0)).unwrap_err();
        assert!(err.contains("nothing heats or cools"), "{err}");
        study.loads = vec![WireLoad::HeatGeneration { name: "Coil".into(), body: None, power_w_m3: 1e6 }];
        assert!(!has_heat_sink(&study));
        assert!(study_readiness(&study, Some(2700.0)).is_ok(), "an insulated part with heat generation warms up");
        assert!(study_readiness(&study, None).unwrap_err().contains("density"));
        assert!(study_readiness(&study, Some(f64::NAN)).is_err());

        // Harmonic: a mechanical load (supports optional), then a density.
        let mut study = study_of(StudyKind::Harmonic.default_analysis());
        study.loads = vec![WireLoad::HeatGeneration { name: "Coil".into(), body: None, power_w_m3: 1e6 }];
        assert!(study_readiness(&study, Some(2700.0)).unwrap_err().contains("mechanical load"), "a thermal load does not drive a vibration");
        study.loads =
            vec![WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Shaker".into(), face_names: vec!["F2".into()], force_n: [0.0, 0.0, 5.0] }];
        assert!(study_readiness(&study, Some(2700.0)).is_ok(), "a free part is fine: inertia holds it");
        assert!(study_readiness(&study, None).unwrap_err().contains("density"));
    }

    #[test]
    fn a_transient_result_opens_paused_on_its_end_time_coloured_by_temperature() {
        use crate::tests_support::{armed_transient_state, sample_completed_transient};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_transient_state(&session, "tr", "Bar");
        assert!(st.is_transient_result() && st.is_thermal_only_result() && st.is_frame_series_result());
        assert!(!st.is_mode_result() && !st.is_harmonic_result() && !st.is_load_ramp_result() && st.is_animatable_result());
        assert_eq!((st.quantity, st.deform_scale, st.anim_playing), (ResultQuantity::TemperatureC, 0.0, false));
        assert_eq!(st.palette(), ScalarPalette::Inferno);
        assert_eq!((st.active_increment, st.increment_frame_count(), st.active_increment_idx()), (None, 3, 2));
        assert_eq!(st.active_frame(), FrameSel::increment(2));
        assert_eq!(st.display_deform_scale(), 0.0);
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::increment(2));
        assert!((ov.field_max - 90.0).abs() < 1e-4, "the end time: {}", ov.field_max);
        assert!(panel::offered_quantities(&st).iter().all(|q| q.is_thermal()));

        // Scrub to t = 30 s: its own, cooler temperatures.
        st.set_active_increment(1);
        assert_eq!(st.active_increment, Some(1));
        let ov = st.cached_overlay.clone().unwrap();
        assert!((ov.field_max - 60.0).abs() < 1e-4, "t = 30 s: {}", ov.field_max);
        assert_eq!(panel::frame_value(st.last_result.as_ref().unwrap().surface_field.as_ref().unwrap(), 1), Some(30.0));
        // The heat flux is written at the end time only: earlier frames draw the temperature.
        st.set_quantity(ResultQuantity::HeatFluxWm2);
        assert_eq!(st.drawn_quantity(), ResultQuantity::TemperatureC);
        st.set_active_increment(2);
        assert_eq!((st.active_increment, st.drawn_quantity()), (None, ResultQuantity::HeatFluxWm2));

        // Playback steps the saved times and loops.
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 0);
        let ctx = egui::Context::default();
        let mut moved = false;
        for i in 0..12 {
            tick_at(&mut st, &session, &ctx, f64::from(i) * 0.25);
            moved |= st.active_increment_idx() != 0;
        }
        assert!(moved, "playback advances the time");

        // A re-solve keeps the chosen time; a fresh solve opens on the end time.
        st.set_anim_playing(false);
        st.set_active_increment(1);
        st.adopt_display_defaults(&sample_completed_transient("tr", "Bar"), false);
        assert_eq!(st.active_increment, Some(1));
        st.adopt_display_defaults(&sample_completed_transient("tr", "Bar"), true);
        assert_eq!(st.active_increment, None);

        // Moving on to a static result drops the time frame and the thermal view.
        st.set_active_increment(0);
        let done = crate::tests_support::sample_completed_solve("tr", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!((st.quantity, st.active_increment), (ResultQuantity::VonMisesAvgMpa, None));
        assert_eq!(st.active_frame(), FrameSel::STATIC);
        assert!(st.deform_scale > 0.0);
    }

    #[test]
    fn a_harmonic_result_opens_on_its_resonance_peak_and_vibrates_on_request() {
        use crate::tests_support::{armed_harmonic_state, sample_completed_harmonic, sample_harmonic_field};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_harmonic_state(&session, "h", "Bar");
        assert!(st.is_harmonic_result() && st.is_frame_series_result() && st.is_animatable_result());
        assert!(!st.is_mode_result() && !st.is_thermal_only_result() && !st.is_load_ramp_result() && !st.is_nonlinear_result());
        assert_eq!((st.quantity, st.user_show_ghost, st.anim_playing, st.harmonic_vibrate), (ResultQuantity::DisplacementMagMm, true, false, false));
        // The thinned sweep's peak (250 Hz) is frame 2 of 4, not the last frame.
        assert_eq!((st.active_increment, st.increment_frame_count(), st.default_increment_idx(), st.active_increment_idx()), (None, 4, 2, 2));
        assert_eq!(st.active_frame(), FrameSel::increment(2));
        let sf = sample_harmonic_field();
        let auto = overlay::auto_deform_scale_physical(&sf, 2);
        assert!(auto > 0.0 && (st.deform_scale - auto).abs() < 1e-6, "{} vs {auto}", st.deform_scale);
        assert!((st.auto_deform_scale_now() - auto).abs() < 1e-6, "one scale for every frequency");
        assert!(panel::offered_quantities(&st).iter().all(|q| q.is_displacement()));
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::increment(2));
        assert!((ov.field_max - 0.4).abs() < 1e-4, "peak amplitude in mm: {}", ov.field_max);

        // Scrubbing: off-peak frames are stored, the peak is the default again.
        st.set_active_increment(3);
        assert_eq!(st.active_increment, Some(3));
        st.set_active_increment(99);
        assert_eq!(st.active_increment, Some(3), "past the end clamps to the last frame");
        st.set_active_increment(2);
        assert_eq!(st.active_increment, None);

        // Without Vibrate the shape is drawn as solved whatever the phase; with it, it swings.
        st.set_anim_phase(0.75);
        assert_eq!(st.display_deform_scale(), st.deform_scale);
        st.set_harmonic_vibrate(true);
        assert_eq!(st.anim_phase, PEAK_PHASE);
        assert!((st.display_deform_scale() - st.deform_scale).abs() < 1e-7);
        st.set_anim_phase(0.75);
        assert!((st.display_deform_scale() + st.deform_scale).abs() < 1e-7, "{}", st.display_deform_scale());

        // Play with Vibrate swings the shape and keeps the frequency.
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        let ctx = egui::Context::default();
        let phase = st.anim_phase;
        tick_at(&mut st, &session, &ctx, 0.0);
        tick_at(&mut st, &session, &ctx, 0.05);
        assert!((st.anim_phase - phase).abs() > 1e-6);
        assert_eq!(st.active_increment_idx(), 2);
        // Play without it steps the swept frequencies.
        st.set_harmonic_vibrate(false);
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 3);
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 0, "wraps to the first frequency");
        // Vibrate needs a deformation to show.
        st.set_harmonic_vibrate(true);
        st.deform_scale = 0.0;
        assert!(!animation_active(&st));

        // A fresh solve opens on the peak again, paused, not vibrating.
        st.adopt_display_defaults(&sample_completed_harmonic("h", "Bar"), true);
        assert_eq!((st.active_increment, st.harmonic_vibrate, st.anim_playing), (None, false, false));
        assert!((st.deform_scale - auto).abs() < 1e-6);
        // The VTU export writes the peak frame.
        let res = st.last_result.as_ref().unwrap();
        assert_eq!(
            fx_engine_fea::export_vtu::export_frame(&res.summary, res.surface_field.as_ref().unwrap()),
            fx_engine_fea::export_vtu::VtuFrame::Single(2)
        );

        // Moving on to a static result: von Mises, the static frame, a static deformation.
        let done = crate::tests_support::sample_completed_solve("h", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!((st.quantity, st.active_increment, st.harmonic_vibrate), (ResultQuantity::VonMisesAvgMpa, None, false));
        assert_eq!(st.active_frame(), FrameSel::STATIC);
    }

    /// The sample static result with fatigue fields on its surface and a one-tet volume field.
    fn fatigue_solve(study_id: &str, body: &str) -> CompletedSolve {
        use fx_fea_types::{FieldLocation, NamedScalarField, WireVolumeField, WireVolumeScalar};
        let mut done = crate::tests_support::sample_completed_solve(study_id, body);
        if let Some(frame) = done.surface_field.as_mut().and_then(|sf| sf.frames.first_mut()) {
            let values = vec![9.0, 5.5, 9.0, 6.0];
            frame.fields.push(NamedScalarField {
                name: fx_fea_types::FIELD_FATIGUE_LOG_LIFE.into(),
                unit: "".into(),
                location: FieldLocation::Node,
                min_val: 5.5,
                max_val: 9.0,
                values,
            });
        }
        done.volume_field = Some(std::sync::Arc::new(WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
            displacements_m: vec![[0.0; 3]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![
                WireVolumeScalar { name: fx_fea_types::FIELD_VON_MISES_AVG.into(), values: vec![8e6, 12e6, 9e6, 10e6] },
                WireVolumeScalar { name: fx_fea_types::FIELD_FATIGUE_LOG_LIFE.into(), values: vec![9.0, 5.5, 9.0, 6.0] },
            ],
        }));
        done
    }

    #[test]
    fn fatigue_fields_offer_their_chips_and_the_volume_field_fills_the_section() {
        use crate::overlay::{SectionAxis, SectionCut};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        assert!(!panel::offered_quantities(&st).iter().any(|q| q.is_fatigue()), "no fatigue field, no fatigue chip");
        assert!(st.section_cap_field().is_none(), "no volume field, no cap");

        st.last_result = Some(Arc::new(fatigue_solve("study-1", "Bar")));
        st.rebuild_overlay();
        let offered = panel::offered_quantities(&st);
        assert!(offered.contains(&ResultQuantity::FatigueLogLife));
        assert!(!offered.contains(&ResultQuantity::FatigueDamage), "only the fields the result carries");
        st.set_quantity(ResultQuantity::FatigueLogLife);
        assert_eq!(st.drawn_quantity(), ResultQuantity::FatigueLogLife);
        let ov = st.cached_overlay.clone().unwrap();
        assert!(ov.field_available && ov.quantity == ResultQuantity::FatigueLogLife);
        assert_eq!((ov.field_min, ov.field_max), (5.5, 9.0));
        st.quantity = ResultQuantity::FatigueDamage;
        assert_eq!(st.drawn_quantity(), ResultQuantity::VonMisesAvgMpa, "a missing fatigue field draws von Mises");
        st.set_quantity(ResultQuantity::FatigueLogLife);

        // Without a cut there is no cap; a cut across the tet fills it on top of the clipped skin.
        assert!(st.section_cap_field().is_some());
        let tri = solidcraft_viewport_gpu::view::TRI_SIZE;
        st.set_section(SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false });
        let mut with_caps = GpuScene::default();
        draw(&st, &mut with_caps);
        let mut without = GpuScene::default();
        st.last_result.as_mut().map(std::sync::Arc::make_mut).unwrap().volume_field = None;
        assert!(st.section_cap_field().is_none());
        draw(&st, &mut without);
        assert_eq!(with_caps.tris.len() / tri, without.tris.len() / tri + 3, "one cap triangle for the one cut tet");

        // A mode-shape result never fills its cut with the static volume field.
        let mut modal = crate::tests_support::sample_completed_modal("study-1", "Bar");
        modal.volume_field = fatigue_solve("study-1", "Bar").volume_field;
        st.adopt_display_defaults(&modal, false);
        st.last_result = Some(Arc::new(modal));
        st.rebuild_overlay();
        assert!(st.section_cap_field().is_none());
        assert!(!panel::offered_quantities(&st).iter().any(|q| q.is_fatigue()));
    }

    #[test]
    fn export_sculpted_stl_writes_the_solid_region_at_the_solid_threshold() {
        use fx_fea_types::{WireVolumeField, WireVolumeScalar};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = crate::tests_support::armed_topology_state(&session, "topo", "Bar");
        // Isolate off: the exporter's default; on: the view's Solid Threshold (kept in range).
        st.iso_clip = false;
        assert_eq!(stl_export_threshold(&st), fx_engine_fea::export_iso::DEFAULT_STL_THRESHOLD);
        st.iso_clip = true;
        st.solid_threshold = 0.3;
        assert_eq!(stl_export_threshold(&st), 0.3);
        st.solid_threshold = 0.99;
        assert_eq!(stl_export_threshold(&st), fx_engine_fea::export_iso::STL_THRESHOLD_RANGE.1);
        st.solid_threshold = f32::NAN;
        assert_eq!(stl_export_threshold(&st), fx_engine_fea::export_iso::DEFAULT_STL_THRESHOLD);
        st.iso_clip = false;

        let dir = std::env::temp_dir().join(format!("fx-ui-fea-stl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();
        // No volume field: refused, and the notice says why.
        assert!(export_stl_selected_in(&mut st, Some(&dir_s)).is_err());
        assert!(st.export_notice_is_error && st.last_export_notice.as_deref().is_some_and(|n| n.contains("volume field")));

        // One solid tetrahedron: its four faces.
        if let Some(r) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            r.staleness.solve_hash = "topo-hash-1".into();
            r.volume_field = Some(std::sync::Arc::new(WireVolumeField {
                positions_m: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
                displacements_m: vec![[0.0; 3]; 4],
                tet_corners: vec![[0, 1, 2, 3]],
                fields: vec![WireVolumeScalar { name: fx_fea_types::FIELD_DENSITY.into(), values: vec![1.0; 4] }],
            }));
        }
        export_stl_selected_in(&mut st, Some(&dir_s)).unwrap();
        assert!(st.is_exporting() && st.is_exporting_kind(ExportKind::Stl));
        let ctx = egui::Context::default();
        let done = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        let tris = done.triangle_count.unwrap();
        assert!(tris >= 4, "{tris} triangles");
        assert!(done.path.extension().is_some_and(|e| e == "stl") && done.path.starts_with(&dir));
        let bytes = std::fs::read(&done.path).unwrap();
        assert_eq!(bytes.len(), fx_engine_fea::export_iso::STL_HEADER_BYTES + 4 + tris * fx_engine_fea::export_iso::STL_TRIANGLE_BYTES);
        let notice = st.last_export_notice.clone().unwrap_or_default();
        assert!(!st.export_notice_is_error && notice.contains(&format!("{tris} triangles")) && notice.contains("Saved"), "{notice}");

        // A second export of the same study never overwrites the first file.
        export_stl_selected_in(&mut st, Some(&dir_s)).unwrap();
        let second = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        assert_ne!(second.path, done.path, "default STL exports must never overwrite an existing file");
        assert_eq!(std::fs::read(&done.path).unwrap(), bytes);
        assert!(second.path.exists());
        let _ = std::fs::remove_dir_all(&dir);

        // A static result is no topology layout.
        let mut st = crate::tests_support::armed_state(&session, "s", "Bar");
        assert!(export_stl_selected_in(&mut st, Some(&dir_s)).unwrap_err().contains("topology"));
    }

    // ----- Phase 5D: topology optimization and the design optimizer -----

    #[test]
    fn topology_is_a_study_kind_needing_one_solid_a_support_and_a_load() {
        let analysis = WireAnalysisType::topology_default();
        assert_eq!(StudyKind::of(&analysis), StudyKind::Topology);
        assert_eq!((StudyKind::Topology.index(), StudyKind::from_index(8)), (8, StudyKind::Topology));
        assert_eq!(StudyKind::ALL.len(), 12, "drop test, random PSD and CFD follow topology");
        assert!(StudyKind::ALL.iter().enumerate().all(|(i, k)| k.index() == i));
        assert_eq!(StudyKind::Topology.default_analysis(), analysis);
        assert!(!StudyKind::Topology.uses_thermal());
        assert_eq!(panel::default_study_name(StudyKind::Topology), "Topology Study");

        let mut study = study_of(analysis);
        assert!(is_single_solid(&study));
        assert!(study_readiness(&study, Some(2700.0)).unwrap_err().contains("support"));
        study.constraints.push(WireConstraint::Fixed { face_refs: Vec::new(), name: "Base".into(), face_names: vec!["F1:-x".into()] });
        study.loads = vec![WireLoad::HeatGeneration { name: "Coil".into(), body: None, power_w_m3: 1e6 }];
        assert!(study_readiness(&study, Some(2700.0)).is_err(), "a thermal load is no mechanical load");
        study.loads =
            vec![WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Tip".into(), face_names: vec!["F2".into()], force_n: [0.0, 0.0, 5.0] }];
        assert!(study_readiness(&study, None).is_ok(), "stiffness needs no density");
        study.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        assert!(!is_single_solid(&study));
        assert!(study_readiness(&study, Some(2700.0)).unwrap_err().contains("single solid"));
    }

    #[test]
    fn a_topology_result_opens_on_its_final_layout_coloured_by_density_and_isolated() {
        use crate::tests_support::{armed_topology_state, sample_completed_topology};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_topology_state(&session, "t", "Bar");
        assert!(st.is_topology_result() && st.is_frame_series_result() && st.is_animatable_result());
        assert!(!st.is_mode_result() && !st.is_harmonic_result() && !st.is_transient_result() && !st.is_nonlinear_result());
        assert_eq!((st.quantity, st.drawn_quantity(), st.iso_clip), (ResultQuantity::Density, ResultQuantity::Density, true));
        assert_eq!(st.deform_scale, 0.0, "the layout is shown undeformed");
        assert_eq!((st.active_increment, st.increment_frame_count(), st.active_increment_idx()), (None, 4, 3));
        assert_eq!(st.active_frame(), FrameSel::increment(3));
        assert_eq!(st.palette(), solidcraft_viewport::ScalarPalette::Viridis);
        assert!(panel::offered_quantities(&st).contains(&ResultQuantity::Density));

        // Isolate keeps the material past the solid threshold; the slider moves it.
        let scale = st.resolved_scale().unwrap();
        assert_eq!((scale.low, scale.high, scale.iso_clip), (overlay::DEFAULT_SOLID_THRESHOLD, 1.0, true));
        st.solid_threshold = 0.7;
        assert_eq!(st.resolved_scale().unwrap().low, 0.7);
        st.iso_clip = false;
        let whole = st.resolved_scale().unwrap();
        assert_eq!((whole.low, whole.high), (0.0, 1.0), "every iteration on one void-to-solid scale");

        // Scrubbing back to the uniform start, then playback.
        st.set_active_increment(0);
        assert_eq!(st.active_increment, Some(0));
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!((ov.frame, ov.quantity), (FrameSel::increment(0), ResultQuantity::Density));
        assert!((ov.field_max - 0.4).abs() < 1e-6 && (ov.field_min - 0.4).abs() < 1e-6);
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 1);

        // A re-solve keeps the chosen frame; a fresh solve opens on the final layout.
        st.set_anim_playing(false);
        st.adopt_display_defaults(&sample_completed_topology("t", "Bar"), false);
        assert_eq!(st.active_increment, Some(1));
        st.adopt_display_defaults(&sample_completed_topology("t", "Bar"), true);
        assert_eq!(st.active_increment, None);

        // Moving on to a static result drops the density view and Isolate.
        let done = crate::tests_support::sample_completed_solve("t", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!((st.quantity, st.iso_clip, st.active_frame()), (ResultQuantity::VonMisesAvgMpa, false, FrameSel::STATIC));
        assert!(!panel::offered_quantities(&st).contains(&ResultQuantity::Density), "no density field, no density chip");
    }

    #[test]
    fn the_optimizer_draft_adds_parameters_with_bounds_and_builds_its_request() {
        let mut draft = OptimizerDraft::default();
        assert_eq!((draft.max_evaluations, draft.objective), (DEFAULT_PANEL_OPTIMIZE_EVALS, fx_fea_types::OptimizeObjective::MinimizeMass));
        assert!(draft.constraints().is_empty());
        let params: Vec<(String, Option<f64>)> = vec![
            ("wall".into(), Some(4.0)),
            ("rib".into(), Some(-2.0)),
            ("gap".into(), Some(0.0)),
            ("fillet".into(), None),
            ("depth".into(), Some(10.0)),
        ];
        for _ in 0..6 {
            draft.add_variable(&params);
        }
        let names: Vec<&str> = draft.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["wall", "rib", "gap", "fillet"], "at most four, never twice");
        let bounds: Vec<(f64, f64)> = draft.variables.iter().map(|v| (v.min, v.max)).collect();
        assert_eq!(bounds, [(2.0, 6.0), (-3.0, -1.0), (-1.0, 1.0), (-1.0, 1.0)]);
        assert!(!draft.add_variable(&params));
        assert_eq!(default_bounds(f64::NAN), (-1.0, 1.0));

        draft.min_safety_factor = Some(2.0);
        draft.max_displacement_mm = Some(0.5);
        draft.min_first_freq_hz = Some(120.0);
        draft.max_evaluations = 99;
        let request = draft.request("s1");
        assert_eq!(request.study_id, "s1");
        assert_eq!(request.max_evaluations, Some(MAX_PANEL_OPTIMIZE_EVALS));
        assert_eq!(request.constraints.max_displacement_m, Some(0.5e-3));
        assert_eq!((request.constraints.min_safety_factor, request.constraints.min_first_freq_hz), (Some(2.0), Some(120.0)));
        assert!(request.constraints.max_von_mises_pa.is_none() && request.variables.len() == 4);
        draft.max_evaluations = 1;
        assert_eq!(draft.request("s1").max_evaluations, Some(MIN_PANEL_OPTIMIZE_EVALS));
    }

    #[test]
    fn the_optimizer_refuses_without_a_study_and_reports_a_bad_design_off_the_window_thread() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = State::default();
        assert!(optimize_selected(&mut st, &session).unwrap_err().contains("study"));
        assert!(!st.is_optimizing() && !cancel(&mut st));

        let request = OptimizerDraft::default().request("s1");
        let mut job = FeaOptimizeJob::start("not a design".into(), request, 1, 7);
        let progress = job.progress();
        assert_eq!((progress.total, progress.best_objective), (DEFAULT_PANEL_OPTIMIZE_EVALS as usize, None));
        let outcome = (0..400).find_map(|_| {
            let polled = job.try_poll();
            if polled.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            polled
        });
        #[cfg(not(target_arch = "wasm32"))]
        assert!(outcome.is_some_and(|o| o.is_err_and(|e| e.contains("could not be read"))));
        #[cfg(target_arch = "wasm32")]
        assert!(outcome.is_some_and(|o| o.is_err_and(|e| e == OPTIMIZE_BROWSER_REFUSAL)));
    }

    // ----- Phase 5B: drop test and random vibration -----

    #[test]
    fn drop_test_and_random_psd_are_study_kinds_with_their_own_readiness() {
        assert_eq!((StudyKind::DropTest.index(), StudyKind::from_index(9)), (9, StudyKind::DropTest));
        assert_eq!((StudyKind::RandomPsd.index(), StudyKind::from_index(10)), (10, StudyKind::RandomPsd));
        assert_eq!(StudyKind::DropTest.default_analysis(), WireAnalysisType::drop_test_default());
        let psd = StudyKind::RandomPsd.default_analysis();
        assert_eq!(psd, WireAnalysisType::random_vibration_default(vec![[20.0, 0.01], [2000.0, 0.01]]));
        assert_eq!((StudyKind::of(&psd), StudyKind::of(&WireAnalysisType::drop_test_default())), (StudyKind::RandomPsd, StudyKind::DropTest));
        assert!(!StudyKind::DropTest.uses_thermal() && !StudyKind::RandomPsd.uses_thermal());
        assert_eq!(panel::default_study_name(StudyKind::DropTest), "Drop Test");
        assert_eq!(panel::default_study_name(StudyKind::RandomPsd), "Random Vibration Study");

        // A drop test needs no supports or loads: only solid bodies and a density.
        let mut drop = study_of(WireAnalysisType::drop_test_default());
        assert!(drop.constraints.is_empty() && drop.loads.is_empty());
        assert!(study_readiness(&drop, Some(2700.0)).is_ok());
        assert!(study_readiness(&drop, None).unwrap_err().contains("density"));
        assert!(study_readiness(&drop, Some(0.0)).unwrap_err().contains("density"));
        drop.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        assert!(study_readiness(&drop, Some(2700.0)).unwrap_err().contains("solid"));

        // A random vibration study needs a structural support (the base) and a density, no load.
        let mut psd = study_of(psd);
        assert!(study_readiness(&psd, Some(2700.0)).unwrap_err().contains("support"));
        psd.constraints =
            serde_json::from_value(serde_json::json!([{"kind": "temperature", "name": "Hot", "face_names": ["F1:-x"], "temperature_c": 80.0}]))
                .unwrap();
        assert!(study_readiness(&psd, Some(2700.0)).unwrap_err().contains("support"), "a temperature is no support");
        psd.constraints = serde_json::from_value(serde_json::json!([{"kind": "fixed", "name": "Base", "face_names": ["F1:-x"]}])).unwrap();
        assert!(study_readiness(&psd, Some(2700.0)).is_ok());
        assert!(study_readiness(&psd, None).unwrap_err().contains("density"));
    }

    #[test]
    fn a_drop_result_opens_paused_on_its_peak_stress_frame_at_true_scale_and_plays_through_time() {
        use crate::tests_support::{armed_drop_state, sample_drop_field, sample_drop_summary};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_drop_state(&session, "d", "Bar");
        assert!(st.is_drop_result() && st.is_frame_series_result() && st.is_animatable_result());
        assert!(!st.is_psd_result() && !st.is_mode_result() && !st.is_load_ramp_result() && !st.is_nonlinear_result());
        // Frame 2 has the field's largest stress (the history's own peak point is 3).
        assert_eq!((st.increment_frame_count(), st.playable_frame_count(), st.active_increment_idx()), (5, 5, 2));
        assert_eq!((st.active_increment, st.anim_playing, st.quantity), (None, false, ResultQuantity::VonMisesAvgMpa));
        assert_eq!((st.deform_scale, st.display_deform_scale(), st.auto_deform_scale_now()), (1.0, 1.0, DROP_DEFORM_SCALE));
        assert_eq!(st.cached_overlay.as_ref().map(|o| o.frame), Some(FrameSel::increment(2)));
        assert_eq!(st.active_drop_history_index(), Some(2));
        assert!(panel::offered_quantities(&st).contains(&ResultQuantity::VonMisesAvgMpa));

        // Play steps through the output times, wrapping.
        st.set_anim_playing(true);
        step_increments(&mut st, 2.0);
        assert_eq!((st.active_increment_idx(), st.active_drop_history_index()), (4, Some(4)));
        step_increments(&mut st, 1.0);
        assert_eq!(st.active_increment_idx(), 0);
        st.set_active_increment(2);
        assert_eq!(st.active_increment, None, "the peak frame stays the default");

        // The peak frame: the field's largest stress, else the history's, else the last frame.
        let summary = sample_drop_summary();
        let mut field = sample_drop_field();
        assert_eq!(drop_peak_frame(&summary, &field), 2);
        for f in &mut field.frames {
            f.fields.retain(|x| x.name != fx_fea_types::FIELD_VON_MISES_AVG);
        }
        assert_eq!(drop_peak_frame(&summary, &field), 3);
        let empty = fx_fea_types::WireDropSummary { history: Vec::new(), ..summary };
        assert_eq!(drop_peak_frame(&empty, &field), 4);
    }

    #[test]
    fn drop_section_cap_matches_only_the_real_stored_peak_frame_and_withholds_when_ambiguous() {
        use crate::tests_support::{armed_drop_state, sample_completed_drop};
        use fx_fea_types::{FieldLocation, NamedScalarField, SurfaceFrame, WireVolumeField, WireVolumeScalar};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let volume = std::sync::Arc::new(WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
            displacements_m: vec![[0.0; 3]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![WireVolumeScalar { name: fx_fea_types::FIELD_VON_MISES_AVG.into(), values: vec![20e6, 120e6, 50e6, 70e6] }],
        });

        // Early impact peak at frame 1 (t=250.00 µs), followed by rebound at frames 2 and 3 (last frame).
        let mut st = armed_drop_state(&session, "d-cap", "Bar");
        let mut early_peak = sample_completed_drop("d-cap", "Bar");
        let make_frame = |label: &str, mpa: f32, dz: f32| SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0, 0.0, dz]; 4],
            max_displacement_m: dz.abs(),
            fields: vec![NamedScalarField {
                name: fx_fea_types::FIELD_VON_MISES_AVG.into(),
                unit: "Pa".into(),
                location: FieldLocation::Node,
                min_val: 0.0,
                max_val: mpa * 1e6,
                values: vec![mpa * 0.2e6, mpa * 1e6, mpa * 0.5e6, mpa * 0.4e6],
            }],
            value: None,
            sample_index: None,
        };
        if let Some(sf) = early_peak.surface_field.as_mut() {
            sf.frames = vec![
                make_frame("t=0.00 µs", 0.0, 0.0),
                make_frame("t=250.00 µs", 120.0, -2e-4),
                make_frame("t=750.00 µs", 55.0, -1e-4),
                make_frame("t=1.500 ms", 15.0, 3e-4),
            ];
        }
        let pt = |time_s: f64, mpa: f64, disp: f64| fx_fea_types::WireDropHistoryPoint {
            time_s,
            max_displacement_m: disp,
            max_von_mises_pa: mpa * 1e6,
            kinetic_energy_j: 0.1,
            internal_energy_j: 0.1,
            contact_force_n: 0.0,
        };
        if let Some(drop) = early_peak.summary.drop_test.as_mut() {
            drop.peak_von_mises_pa = 120e6;
            drop.history = vec![pt(0.0, 0.0, 0.0), pt(2.5e-4, 120.0, 2e-4), pt(7.5e-4, 55.0, 1e-4), pt(1.5e-3, 15.0, 3e-4)];
        }
        early_peak.volume_field = Some(volume.clone());
        st.adopt_display_defaults(&early_peak, true);
        st.last_result = Some(Arc::new(early_peak));
        st.rebuild_overlay();
        assert_eq!(st.active_increment_idx(), 1, "opens on the early impact peak");
        assert!(st.section_cap_field().is_some(), "volume cap matches the stored impact peak");
        for other in [0, 2, 3] {
            st.set_active_increment(other);
            assert!(st.section_cap_field().is_none(), "no cap on non-peak / rebound frame {other}");
        }
        st.set_active_increment(1);
        assert!(st.section_cap_field().is_some(), "returning to the impact peak restores the cap");

        // Ambiguous peak (thinned out of stored surface frames): withheld on every frame.
        if let Some(res) = st.last_result.as_mut()
            && let Some(sf) = Arc::make_mut(res).surface_field.as_mut()
        {
            sf.frames.remove(1);
        }
        st.active_increment = None;
        st.rebuild_overlay();
        for k in 0..st.increment_frame_count() {
            st.set_active_increment(k);
            assert!(st.section_cap_field().is_none(), "missing peak frame must withhold cap on frame {k}");
        }

        // Tied peak stresses in history: ambiguous, withheld even when the frame time exists.
        let mut tied = sample_completed_drop("d-cap", "Bar");
        tied.volume_field = Some(volume);
        if let Some(drop) = tied.summary.drop_test.as_mut() {
            drop.history[2].max_von_mises_pa = drop.peak_von_mises_pa;
        }
        st.adopt_display_defaults(&tied, true);
        st.last_result = Some(Arc::new(tied));
        st.rebuild_overlay();
        for k in 0..st.increment_frame_count() {
            st.set_active_increment(k);
            assert!(st.section_cap_field().is_none(), "tied history peak must withhold cap on frame {k}");
        }
    }

    #[test]
    fn a_psd_result_opens_on_its_3_sigma_frame_toggles_to_1_sigma_and_never_plays() {
        use crate::tests_support::{armed_drop_state, armed_psd_state};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_psd_state(&session, "p", "Bar");
        assert!(st.is_psd_result() && st.is_frame_series_result() && !st.is_drop_result());
        assert_eq!((st.increment_frame_count(), st.playable_frame_count()), (2, 0));
        assert_eq!(st.active_increment_idx(), fx_fea_types::PSD_FRAME_3SIGMA);
        assert_eq!((st.active_increment, st.quantity), (None, ResultQuantity::VonMisesAvgMpa));
        assert!(!st.is_animatable_result() && !st.is_load_ramp_result());
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(ov.frame, FrameSel::increment(1));
        let three_sigma_max = ov.field_max;
        assert!(st.deform_scale > 0.0 && st.deform_scale == st.auto_deform_scale_now());

        // The 1σ RMS toggle: frame 0, a third of the 3σ stress; back to 3σ stores the default.
        st.set_active_increment(fx_fea_types::PSD_FRAME_1SIGMA);
        assert_eq!(st.active_increment, Some(0));
        let ov = st.cached_overlay.clone().unwrap();
        assert!((ov.field_max * 3.0 - three_sigma_max).abs() < 1e-3 * three_sigma_max.abs(), "{} vs {three_sigma_max}", ov.field_max);
        st.set_active_increment(fx_fea_types::PSD_FRAME_3SIGMA);
        assert_eq!(st.active_increment, None);

        // Play does nothing to the statistics, and the solid's caps are not drawn for them.
        st.set_anim_playing(true);
        assert!(!animation_active(&st));
        step_increments(&mut st, 3.0);
        assert_eq!(st.active_increment_idx(), 1);
        assert!(st.section_cap_field().is_none());

        // Real worker PSD results also carry `summary.modal`: must never be misclassified as mode
        // shapes, and UI export selection follows the active 1σ / 3σ frame.
        let mut with_modal = crate::tests_support::sample_completed_psd("p", "Bar");
        with_modal.summary.modal = crate::tests_support::sample_completed_modal("p", "Bar").summary.modal;
        st.adopt_display_defaults(&with_modal, true);
        st.last_result = Some(Arc::new(with_modal));
        st.rebuild_overlay();
        assert!(!st.is_mode_result(), "PSD carrying modal metadata must not be treated as a mode solve");
        assert!(st.is_psd_result() && st.is_frame_series_result() && !st.is_animatable_result());
        assert_eq!(st.active_increment_idx(), fx_fea_types::PSD_FRAME_3SIGMA);
        assert_eq!(st.display_deform_scale(), st.deform_scale);
        let res = st.last_result.as_ref().unwrap();
        let sf = res.surface_field.as_ref().unwrap();
        assert_eq!(
            fx_engine_fea::export_vtu::selected_export_frame(&res.summary, sf, st.active_frame().idx),
            fx_engine_fea::export_vtu::VtuFrame::Single(fx_fea_types::PSD_FRAME_3SIGMA)
        );
        st.set_active_increment(fx_fea_types::PSD_FRAME_1SIGMA);
        let res = st.last_result.as_ref().unwrap();
        let sf = res.surface_field.as_ref().unwrap();
        assert_eq!(
            fx_engine_fea::export_vtu::selected_export_frame(&res.summary, sf, st.active_frame().idx),
            fx_engine_fea::export_vtu::VtuFrame::Single(fx_fea_types::PSD_FRAME_1SIGMA)
        );

        // A drop result after it opens on its own defaults (and the other way round).
        let mut st = armed_psd_state(&session, "d", "Bar");
        let drop = crate::tests_support::sample_completed_drop("d", "Bar");
        st.adopt_display_defaults(&drop, false);
        assert_eq!(st.deform_scale, DROP_DEFORM_SCALE);
        let mut st = armed_drop_state(&session, "p", "Bar");
        st.set_quantity(ResultQuantity::DisplacementMagMm);
        let psd = crate::tests_support::sample_completed_psd("p", "Bar");
        st.adopt_display_defaults(&psd, true);
        assert_eq!(st.quantity, ResultQuantity::DisplacementMagMm, "a chosen structural quantity stays on the same study");
        st.last_result = Some(Arc::new(psd));
        assert_eq!(st.deform_scale, st.auto_deform_scale_now(), "the 3σ peak's automatic scale, not the drop's true scale");
    }

    // ----- Phase 5A: CFD airflow and conjugate heat transfer -----

    #[test]
    fn cfd_is_a_study_kind_needing_only_a_solid_body() {
        let cfd = WireAnalysisType::cfd_default();
        assert_eq!((StudyKind::Cfd.index(), StudyKind::from_index(11)), (11, StudyKind::Cfd));
        assert_eq!((StudyKind::of(&cfd), StudyKind::Cfd.default_analysis()), (StudyKind::Cfd, cfd.clone()));
        assert!(!StudyKind::Cfd.uses_thermal() && !cfd.uses_structural());
        assert_eq!(panel::default_study_name(StudyKind::Cfd), "CFD Airflow Study");

        // No supports, loads or density: the flow domain is the boundary condition.
        let mut study = study_of(cfd);
        assert!(study.constraints.is_empty() && study.loads.is_empty());
        assert!(study_readiness(&study, None).is_ok());
        assert!(study_readiness(&study, Some(0.0)).is_ok());
        // Conjugate heat transfer needs no thermal condition either: the inlet and the heat power set it.
        study.analysis =
            serde_json::from_value(serde_json::json!({"kind": "cfd_flow", "thermal_coupling": true, "solid_heat_power_w": 5.0})).unwrap();
        assert!(study.analysis.is_cfd_thermal());
        assert!(study_readiness(&study, None).is_ok());
        // Shells have no inside for the air to flow around.
        study.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        assert!(study_readiness(&study, None).unwrap_err().contains("solid"));
    }

    #[test]
    fn a_cfd_result_opens_on_velocity_undeformed_without_ghost_and_switches_to_pressure_and_temperature() {
        use crate::tests_support::{armed_cfd_state, sample_completed_cfd};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_cfd_state(&session, "c", "Bar", true);
        assert!(st.is_cfd_result() && !st.is_frame_series_result() && !st.is_mode_result() && !st.is_thermal_only_result());
        assert!(!st.is_load_ramp_result() && !st.is_animatable_result(), "nothing moves in an airflow result");
        assert_eq!((st.quantity, st.deform_scale, st.auto_deform_scale_now()), (ResultQuantity::Velocity, 0.0, 0.0));
        assert!(!st.effective_show_ghost() && !st.iso_clip && st.show_streamlines);
        let ov = st.cached_overlay.clone().unwrap();
        assert!(ov.field_available && ov.quantity == ResultQuantity::Velocity);
        assert!((ov.field_max - 1.4).abs() < 1e-6 && (ov.field_min - 0.2).abs() < 1e-6, "m/s as written");
        assert_eq!(panel::offered_quantities(&st), [ResultQuantity::TemperatureC, ResultQuantity::Velocity, ResultQuantity::Pressure]);

        // Pressure and temperature switch freely and survive a re-solve of the same study.
        st.set_quantity(ResultQuantity::Pressure);
        assert_eq!(st.drawn_quantity(), ResultQuantity::Pressure);
        let ov = st.cached_overlay.clone().unwrap();
        assert!((ov.field_min + 0.4).abs() < 1e-6 && (ov.field_max - 0.6).abs() < 1e-6, "signed Pa");
        st.adopt_display_defaults(&sample_completed_cfd("c", "Bar", true), true);
        assert_eq!(st.quantity, ResultQuantity::Pressure);
        st.set_quantity(ResultQuantity::TemperatureC);
        st.adopt_display_defaults(&sample_completed_cfd("c", "Bar", true), false);
        assert_eq!(st.quantity, ResultQuantity::TemperatureC);
        assert!(st.section_cap_field().is_none(), "no volume field in the sample");

        // Without conjugate heat transfer: no temperature chip, and a stale CFD pick falls back to velocity.
        let mut st = armed_cfd_state(&session, "c", "Bar", false);
        assert_eq!(panel::offered_quantities(&st), [ResultQuantity::Velocity, ResultQuantity::Pressure]);
        let mut gone = sample_completed_cfd("c", "Bar", false);
        if let Some(sf) = gone.surface_field.as_mut() {
            sf.frames[0].fields.retain(|f| f.name != fx_fea_types::FIELD_PRESSURE);
        }
        st.quantity = ResultQuantity::Pressure;
        st.last_result = Some(Arc::new(gone));
        assert_eq!(st.drawn_quantity(), ResultQuantity::Velocity);

        // A static result after it opens on von Mises with the ghost back on.
        let done = crate::tests_support::sample_completed_solve("c", "Bar");
        st.adopt_display_defaults(&done, false);
        st.last_result = Some(Arc::new(done));
        assert_eq!((st.quantity, st.effective_show_ghost()), (ResultQuantity::VonMisesAvgMpa, true));
        assert!(!st.is_cfd_result() && !panel::offered_quantities(&st).iter().any(|q| q.is_cfd()));
        // A static result's quantity gives way to velocity when a CFD result opens.
        let cfd = sample_completed_cfd("c", "Bar", false);
        st.adopt_display_defaults(&cfd, false);
        st.last_result = Some(Arc::new(cfd));
        assert_eq!((st.quantity, st.deform_scale, st.effective_show_ghost()), (ResultQuantity::Velocity, 0.0, false));
    }

    #[test]
    fn view_toggles_start_with_pins_on_mesh_edges_off_and_arrows_at_rest() {
        let st = State::default();
        assert!(st.show_minmax_pins && !st.show_wireframe);
        assert_eq!(st.streamline_phase, 0.0);
        assert!(!st.is_flowing_result(), "no result, nothing flows");
    }

    #[test]
    fn the_users_ghost_choice_survives_a_trip_through_a_cfd_result() {
        use crate::tests_support::{sample_completed_cfd, sample_completed_solve};
        for choice in [false, true] {
            let mut st = State { user_show_ghost: choice, ..State::default() };
            let done = sample_completed_solve("c", "Bar");
            st.adopt_display_defaults(&done, true);
            st.last_result = Some(Arc::new(done));
            assert_eq!(st.effective_show_ghost(), choice);
            // The airflow hides the ghost without touching the choice ...
            let cfd = sample_completed_cfd("c", "Bar", false);
            st.adopt_display_defaults(&cfd, true);
            st.last_result = Some(Arc::new(cfd));
            assert!(!st.effective_show_ghost());
            assert_eq!(st.user_show_ghost, choice, "CFD never writes the user's ghost choice");
            // ... so a structural result afterwards shows what the user had.
            let done = sample_completed_solve("c", "Bar");
            st.adopt_display_defaults(&done, false);
            st.last_result = Some(Arc::new(done));
            assert_eq!(st.effective_show_ghost(), choice);
        }
    }

    #[test]
    fn a_cfd_flow_cut_plane_fills_its_cut_from_the_volumes_flow_fields() {
        use crate::overlay::{SectionAxis, SectionCut, section_plane};
        use fx_fea_types::{WireVolumeField, WireVolumeScalar};
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = crate::tests_support::armed_cfd_state(&session, "c", "Bar", true);
        if let Some(r) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            r.volume_field = Some(std::sync::Arc::new(WireVolumeField {
                positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
                displacements_m: vec![[0.0; 3]; 4],
                tet_corners: vec![[0, 1, 2, 3]],
                fields: vec![
                    WireVolumeScalar { name: fx_fea_types::FIELD_VELOCITY_MAG.into(), values: vec![0.2, 1.4, 0.8, 0.6] },
                    WireVolumeScalar { name: fx_fea_types::FIELD_TEMPERATURE.into(), values: vec![20.0, 40.0, 30.0, 25.0] },
                ],
            }));
        }
        st.rebuild_overlay();
        let tri = solidcraft_viewport_gpu::view::TRI_SIZE;
        let tris = |st: &State| {
            let mut sc = GpuScene::default();
            draw(st, &mut sc);
            sc.tris.len() / tri
        };
        st.set_section(SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false });
        // Pressure is not in this volume: the cut stays open, without failing.
        st.set_quantity(ResultQuantity::Pressure);
        let plane = section_plane(st.cached_overlay.as_ref().unwrap(), st.section).unwrap();
        assert!(overlay::section_caps(st.section_cap_field().unwrap(), ResultQuantity::Pressure, 0.0, None, &plane).is_empty());
        let open = tris(&st);
        // Velocity and temperature are in the volume: the same cut is capped with them.
        for q in [ResultQuantity::Velocity, ResultQuantity::TemperatureC] {
            st.set_quantity(q);
            assert!(st.section_cap_field().is_some(), "{q:?}");
            let plane = section_plane(st.cached_overlay.as_ref().unwrap(), st.section).unwrap();
            let caps = overlay::section_caps(st.section_cap_field().unwrap(), q, 0.0, None, &plane);
            assert!(!caps.is_empty(), "{q:?} caps the cut");
            assert!(tris(&st) > open, "{q:?}: the skin plus its caps");
        }
    }

    #[test]
    fn a_cfd_result_draws_its_streamlines_only_while_they_are_on() {
        use crate::tests_support::armed_cfd_state;
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_cfd_state(&session, "c", "Bar", false);
        let lines = |st: &State| {
            let mut sc = GpuScene::default();
            draw(st, &mut sc);
            sc.lines.len() / solidcraft_viewport_gpu::view::LINE_SIZE
        };
        let with = lines(&st);
        st.show_streamlines = false;
        let without = lines(&st);
        // Two streamlines: 3 + 2 segments, and one two-stroke arrowhead on each.
        assert_eq!(with - without, 5 + 2 * 2, "{with} vs {without}");
    }

    #[test]
    fn play_on_a_cfd_result_glides_the_streamline_arrowheads_downstream() {
        use crate::tests_support::armed_cfd_state;
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_cfd_state(&session, "c", "Bar", false);
        assert!(st.is_flowing_result() && st.streamline_phase == 0.0);
        assert!(!animation_active(&st), "paused until Play");
        st.set_anim_playing(true);
        assert!(animation_active(&st));
        let ctx = egui::Context::default();
        let rev = st.revision;
        for t in [0.0, 0.1, 0.2] {
            let mut out = ctx.run_ui(egui::RawInput { time: Some(t), ..Default::default() }, |_| {});
            out.textures_delta.clear();
            tick_animation(&mut st, &ctx);
        }
        assert!(st.streamline_phase > 0.0 && st.streamline_phase < 1.0, "{}", st.streamline_phase);
        assert_ne!(st.revision, rev, "each step redraws");
        assert_eq!((st.deform_scale, st.quantity), (0.0, ResultQuantity::Velocity), "the field holds still");
        // The phase wraps in [0, 1) and shrugs off non-finite steps.
        st.advance_streamline_phase(2.75);
        assert!((0.0..1.0).contains(&st.streamline_phase));
        let before = st.streamline_phase;
        st.advance_streamline_phase(f32::NAN);
        assert_eq!(st.streamline_phase, before);
        // Without streamlines on screen there is nothing to glide.
        st.show_streamlines = false;
        assert!(!st.is_flowing_result() && !animation_active(&st));
    }

    /// An agent's `sim.solve` without `wait` returns a job at once; the panel follows it (running,
    /// with its progress and Stop) and shows how it ended, and a tick marks the window present so
    /// the long commands start jobs by default (S1).
    #[test]
    fn the_panel_follows_a_solve_an_agent_started_without_waiting() {
        let mut s = solidcraft_engine_app::session();
        s.execute("solid.box", &serde_json::json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s.execute(
            "sim.study.create",
            &serde_json::json!({"id": "bar", "name": "Bar", "body": "Bar",
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -100.0]}]}),
        )
        .unwrap();
        let reply = s
            .execute("sim.solve", &serde_json::json!({"study_id": "bar", "wait": false, "worker_bin": "/nonexistent/fx-ui-fea/fea-worker"}))
            .unwrap();
        assert_eq!(reply["status"], "running");

        let mut st = State::default();
        load_command_result(&mut st, &s, &reply);
        assert!(st.is_running() && !st.is_converging() && st.open, "the panel follows the job");
        assert_eq!(st.selected_study_id.as_deref(), Some("bar"));

        let ctx = egui::Context::default();
        let mut t = 0.0;
        while st.is_running() && t < 600.0 {
            tick_at(&mut st, &s, &ctx, t);
            std::thread::sleep(std::time::Duration::from_millis(10));
            t += 0.1;
        }
        assert!(!st.is_running(), "the job ended");
        assert!(matches!(&st.status, ResultStatus::Failed { message, .. } if !message.is_empty()), "{:?}", st.status);
        assert!(!fx_engine_fea::jobs::waits_by_default(), "a ticking panel means a window: commands start jobs");
        fx_engine_fea::jobs::set_window_present(false);

        // A finished reply still loads as before; a reply that is neither is ignored.
        load_command_result(&mut st, &s, &serde_json::json!({"job_id": "job-x", "status": "done"}));
        assert!(!st.is_running());
    }

    fn wait_for_exports(st: &mut State, session: &Session, ctx: &egui::Context) -> Vec<ExportOutcome> {
        let mut out = Vec::new();
        for _ in 0..500 {
            tick(st, session, ctx);
            out.extend(st.take_export_completions());
            if !st.is_exporting() {
                return out;
            }
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("background export did not finish in time");
    }

    #[test]
    fn hidden_edits_and_study_switches_coalesce_and_share_result_arcs() {
        let mut s = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st1 = study_of(WireAnalysisType::Static);
        st1.id = "study-1".into();
        let mut st2 = study_of(WireAnalysisType::Static);
        st2.id = "study-2".into();
        let payload = fx_fea_types::FeaDocumentData { version: fx_fea_types::STUDY_SCHEMA_VERSION, studies: vec![st1, st2] };
        s.doc_mut()
            .metadata
            .set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, serde_json::to_value(&payload).unwrap())
            .unwrap();

        let mut st = crate::tests_support::armed_drop_state(&s, "study-1", "Bar");
        let res_ptr = Arc::as_ptr(st.last_result.as_ref().unwrap());
        let ov_ptr = Arc::as_ptr(st.cached_overlay.as_ref().unwrap());
        assert_eq!(Arc::strong_count(st.last_result.as_ref().unwrap()), 1);
        assert_eq!(Arc::strong_count(st.cached_overlay.as_ref().unwrap()), 1);
        {
            let shared_res = st.last_result.clone().unwrap();
            let shared_ov = st.cached_overlay.clone().unwrap();
            assert_eq!(Arc::as_ptr(&shared_res), res_ptr);
            assert_eq!(Arc::as_ptr(&shared_ov), ov_ptr);
            assert_eq!(Arc::strong_count(&shared_res), 2);
            assert_eq!(Arc::strong_count(&shared_ov), 2);
        }

        let ctx = egui::Context::default();
        st.open = false;
        st.show_overlay = false;
        // Rapid document edits and a study switch while both panel and overlay are hidden coalesce
        // into zero background checks until a consumer becomes visible again.
        for name in ["Edit 1", "Edit 2", "Edit 3"] {
            s.doc_mut().name = name.into();
            tick(&mut st, &s, &ctx);
            assert!(st.check_job.is_none() && st.check_deferred);
            assert!(matches!(st.status, ResultStatus::Stale { .. }));
            assert!(!st.is_overlay_valid() && !hides_body(&st, "Bar"));
        }
        st.selected_study_id = Some("study-2".into());
        tick(&mut st, &s, &ctx);
        assert!(st.check_job.is_none() && st.check_deferred);

        // Showing the overlay wakes one check for the latest revision and selected study.
        st.show_overlay = true;
        tick(&mut st, &s, &ctx);
        assert!(!st.check_deferred);
        let job = st.check_job.as_ref().expect("deferred check starts once visible");
        assert_eq!((job.doc_revision, job.study_id.as_str()), (s.doc_revision(), "study-2"));
    }

    #[test]
    fn export_all_frames_writes_one_vtu_per_frame_beside_a_pvd_and_refuses_a_single_state() {
        use crate::tests_support::{armed_state, armed_transient_state, sample_completed_solve};
        let dir = std::env::temp_dir().join(format!("fx-ui-fea-all-frames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();
        let ctx = egui::Context::default();
        let session = Session::new(solidcraft_engine::doc::Document::new("DesignA"));

        // A transient thermal series: three frames, labelled by time.
        let mut st = armed_transient_state(&session, "shared", "Bar");
        export_vtu_series_selected_in(&mut st, Some(&dir_s)).unwrap();
        assert!(st.is_exporting_kind(ExportKind::VtuSeries));
        let done = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        assert_eq!((done.kind, done.path.extension().and_then(|e| e.to_str())), (ExportKind::VtuSeries, Some("pvd")));
        let pvd = std::fs::read_to_string(&done.path).unwrap();
        assert_eq!(pvd.matches("<DataSet ").count(), 3, "one DataSet per frame: {pvd}");
        assert!(pvd.contains("timestep=\"0\"") && pvd.contains("timestep=\"30\"") && pvd.contains("timestep=\"60\""), "{pvd}");
        let files: Vec<String> = pvd.split("file=\"").skip(1).map(|rest| rest.split('"').next().unwrap_or_default().to_owned()).collect();
        assert_eq!(files.len(), 3);
        for file in &files {
            assert!(!file.contains('/') && done.path.with_file_name(file).is_file(), "{file} sits beside the .pvd");
        }
        let first = std::fs::read_to_string(done.path.with_file_name(&files[0])).unwrap();
        assert!(first.contains("<VTKFile type=\"UnstructuredGrid\""), "frame files are .vtu documents");

        // A second export never overwrites the first collection or its frames.
        export_vtu_series_selected_in(&mut st, Some(&dir_s)).unwrap();
        let again = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        assert_ne!(again.path, done.path, "a repeat export must not overwrite the collection");
        assert_eq!(std::fs::read_to_string(&done.path).unwrap(), pvd, "original collection untouched");

        // A single static state has no frame series: refused, and the notice says why.
        let mut single = armed_state(&session, "shared", "Bar");
        single.last_result = Some(Arc::new(sample_completed_solve("shared", "Bar")));
        let why = export_vtu_series_selected_in(&mut single, Some(&dir_s)).unwrap_err();
        assert_eq!(why, "Export All Frames needs a frame series or mode shapes");
        assert!(single.export_notice_is_error && !single.is_exporting());
    }

    #[test]
    fn off_thread_exports_cover_vtu_stl_html_selected_frames_and_no_overwrite_defaults() {
        let dir = std::env::temp_dir().join(format!("fx-ui-fea-exports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();
        let ctx = egui::Context::default();

        // 1. VTU: exports the displayed frame (3σ then 1σ) and never overwrites an earlier export.
        let session = Session::new(solidcraft_engine::doc::Document::new("DesignA"));
        let mut st = crate::tests_support::armed_psd_state(&session, "shared", "Bar");
        if let Some(r) = st.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "psd-hash-a".into();
        }
        assert_eq!(st.active_frame().idx, fx_fea_types::PSD_FRAME_3SIGMA);
        export_vtu_selected_in(&mut st, Some(&dir_s)).unwrap();
        let done_3s = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        let vtu_3s = std::fs::read_to_string(&done_3s.path).unwrap();
        assert!(vtu_3s.contains("18000000") && !vtu_3s.contains("Mode_1_Shape"), "3σ frame exported without mode mislabelling");

        st.set_active_increment(fx_fea_types::PSD_FRAME_1SIGMA);
        export_vtu_selected_in(&mut st, Some(&dir_s)).unwrap();
        let done_1s = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        assert_ne!(done_1s.path, done_3s.path, "1σ export must not overwrite the 3σ VTU");
        let vtu_1s = std::fs::read_to_string(&done_1s.path).unwrap();
        assert!(vtu_1s.contains("6000000") && !vtu_1s.contains("18000000"), "1σ frame exported cleanly");
        assert_eq!(std::fs::read_to_string(&done_3s.path).unwrap(), vtu_3s, "original 3σ VTU untouched");

        // 2. HTML Report: two designs sharing the same study id both preserve their reports.
        let make_session = |doc_name: &str, study_name: &str| {
            let mut s = Session::new(solidcraft_engine::doc::Document::new(doc_name));
            let mut study = study_of(WireAnalysisType::Static);
            study.id = "shared".into();
            study.name = study_name.into();
            let payload = fx_fea_types::FeaDocumentData { version: fx_fea_types::STUDY_SCHEMA_VERSION, studies: vec![study] };
            s.doc_mut()
                .metadata
                .set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, serde_json::to_value(&payload).unwrap())
                .unwrap();
            s
        };
        let s_a = make_session("DesignA", "Bracket Alpha");
        let mut st_a = crate::tests_support::armed_state(&s_a, "shared", "Bar");
        if let Some(r) = st_a.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "html-hash-alpha".into();
        }
        export_report_selected_in(&mut st_a, &s_a, Some(&dir_s)).unwrap();
        let rep_a = wait_for_exports(&mut st_a, &s_a, &ctx).pop().unwrap().unwrap();
        let html_a = std::fs::read_to_string(&rep_a.path).unwrap();
        assert!(html_a.contains("Bracket Alpha"));
        assert!(!st_a.export_notice_is_error && st_a.last_export_notice.as_deref().is_some_and(|n| n.contains("Saved")));

        let s_b = make_session("DesignB", "Bracket Beta");
        let mut st_b = crate::tests_support::armed_state(&s_b, "shared", "Bar");
        if let Some(r) = st_b.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "html-hash-beta".into();
        }
        export_report_selected_in(&mut st_b, &s_b, Some(&dir_s)).unwrap();
        let rep_b = wait_for_exports(&mut st_b, &s_b, &ctx).pop().unwrap().unwrap();
        assert_ne!(rep_b.path, rep_a.path, "second design with matching study id must not overwrite first report");
        assert!(std::fs::read_to_string(&rep_a.path).unwrap().contains("Bracket Alpha"));
        assert!(std::fs::read_to_string(&rep_b.path).unwrap().contains("Bracket Beta"));

        // 3. Background export error (STL with all-void densities) surfaces cleanly in notice and completion.
        let mut st_err = crate::tests_support::armed_topology_state(&session, "void-topo", "Bar");
        if let Some(r) = st_err.last_result.as_mut().map(Arc::make_mut) {
            r.volume_field = Some(Arc::new(fx_fea_types::WireVolumeField {
                positions_m: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
                displacements_m: vec![[0.0; 3]; 4],
                tet_corners: vec![[0, 1, 2, 3]],
                fields: vec![fx_fea_types::WireVolumeScalar { name: fx_fea_types::FIELD_DENSITY.into(), values: vec![0.0; 4] }],
            }));
        }
        export_stl_selected_in(&mut st_err, Some(&dir_s)).unwrap();
        let err = wait_for_exports(&mut st_err, &session, &ctx).pop().unwrap().unwrap_err();
        assert!(err.contains("no part of the mesh is solid"), "{err}");
        assert!(st_err.export_notice_is_error && st_err.last_export_notice.as_deref() == Some(err.as_str()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn edits_during_off_thread_export_never_change_saved_snapshot_or_clobber_current_state() {
        use std::sync::Barrier;
        let dir = std::env::temp_dir().join(format!("fx-ui-fea-snapshot-iso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();
        let ctx = egui::Context::default();

        // 1. HTML snapshot isolation: edit study name & material while worker is paused at a barrier.
        let mut session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut study = study_of(WireAnalysisType::Static);
        study.id = "iso".into();
        study.name = "Original Study Name".into();
        study.material.name = "Original Titanium".into();
        let set_study = |s: &mut Session, study: &FeaStudy| {
            let payload = fx_fea_types::FeaDocumentData { version: fx_fea_types::STUDY_SCHEMA_VERSION, studies: vec![study.clone()] };
            s.doc_mut()
                .metadata
                .set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, serde_json::to_value(&payload).unwrap())
                .unwrap();
        };
        set_study(&mut session, &study);
        let mut st = crate::tests_support::armed_state(&session, "iso", "Bar");
        if let Some(r) = st.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "iso-html-1".into();
        }
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let task = build_report_export_task(&st, &session, Some(&dir_s)).unwrap();
        let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
        st.start_export_task_with_hook(task, move || {
            e_bg.wait();
            r_bg.wait();
        })
        .unwrap();
        entered.wait();
        assert!(st.is_exporting() && st.is_exporting_kind(ExportKind::Html));
        assert_eq!(st.export_progress_label().as_deref(), Some("Exporting HTML report…"));

        // Edit the document, study and UI state while the export is in flight.
        study.name = "Mutated Study Name".into();
        study.material.name = "Mutated Plastic".into();
        set_study(&mut session, &study);
        st.open = false;
        st.show_overlay = false;
        tick(&mut st, &session, &ctx);
        assert!(matches!(st.status, ResultStatus::Stale { .. }));
        assert!(st.is_exporting(), "edits must not cancel an in-flight snapshot export");

        release.wait();
        let done = wait_for_exports(&mut st, &session, &ctx).pop().unwrap().unwrap();
        let html = std::fs::read_to_string(&done.path).unwrap();
        assert!(html.contains("Original Study Name") && html.contains("Original Titanium"), "HTML must reflect pre-edit snapshot");
        assert!(!html.contains("Mutated Study Name") && !html.contains("Mutated Plastic"), "edits during export leaked into report");
        assert!(matches!(st.status, ResultStatus::Stale { .. }), "export completion must preserve edited state");
        assert!(!st.export_notice_is_error && st.last_export_notice.as_deref().is_some_and(|n| n.contains("Saved")));

        // 2. VTU snapshot isolation: change displayed PSD frame and drop result while export is paused.
        let mut st_vtu = crate::tests_support::armed_psd_state(&session, "iso-psd", "Bar");
        if let Some(r) = st_vtu.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "iso-vtu-1".into();
        }
        assert_eq!(st_vtu.active_frame().idx, fx_fea_types::PSD_FRAME_3SIGMA);
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let task = build_vtu_export_task(&st_vtu, Some(&dir_s)).unwrap();
        let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
        st_vtu
            .start_export_task_with_hook(task, move || {
                e_bg.wait();
                r_bg.wait();
            })
            .unwrap();
        entered.wait();
        st_vtu.set_active_increment(fx_fea_types::PSD_FRAME_1SIGMA);
        assert_eq!(st_vtu.active_increment, Some(0));
        release.wait();
        let done_vtu = wait_for_exports(&mut st_vtu, &session, &ctx).pop().unwrap().unwrap();
        let vtu = std::fs::read_to_string(&done_vtu.path).unwrap();
        assert!(
            vtu.contains("18000000") && vtu.contains("12000000") && !vtu.contains("1000000") && !vtu.contains("4000000"),
            "VTU must keep the 3σ frame captured at export start: {vtu}"
        );
        assert_eq!(st_vtu.active_increment, Some(0), "export completion must keep the user's new 1σ selection");

        // 3. STL snapshot isolation: raise threshold and clear result while export is paused.
        let mut st_stl = crate::tests_support::armed_topology_state(&session, "iso-stl", "Bar");
        st_stl.iso_clip = true;
        st_stl.solid_threshold = 0.2;
        if let Some(r) = st_stl.last_result.as_mut().map(Arc::make_mut) {
            r.staleness.solve_hash = "iso-stl-1".into();
            r.volume_field = Some(Arc::new(fx_fea_types::WireVolumeField {
                positions_m: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
                displacements_m: vec![[0.0; 3]; 4],
                tet_corners: vec![[0, 1, 2, 3]],
                fields: vec![fx_fea_types::WireVolumeScalar { name: fx_fea_types::FIELD_DENSITY.into(), values: vec![0.4; 4] }],
            }));
        }
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let task = build_stl_export_task(&st_stl, Some(&dir_s)).unwrap();
        let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
        st_stl
            .start_export_task_with_hook(task, move || {
                e_bg.wait();
                r_bg.wait();
            })
            .unwrap();
        entered.wait();
        st_stl.solid_threshold = 0.9;
        st_stl.last_result = None;
        release.wait();
        let done_stl = wait_for_exports(&mut st_stl, &session, &ctx).pop().unwrap().unwrap();
        assert_eq!(done_stl.threshold, Some(0.2));
        assert!(done_stl.triangle_count.unwrap_or(0) >= 4);
        assert!(st_stl.last_result.is_none(), "export completion must not restore cleared state");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_color_limits_are_keyed_by_rendered_quantity_across_thermal_and_nonlinear_fallbacks() {
        let session = Session::new(solidcraft_engine::doc::Document::new("Part"));

        // 1. Transient thermal: Heat Flux -> Temperature (earlier frame) -> Heat Flux.
        let mut st = crate::tests_support::armed_transient_state(&session, "th-c1", "Bar");
        // Final frame (2) carries both Temperature and Heat Flux.
        assert_eq!(st.active_frame().idx, 2);
        st.set_quantity(ResultQuantity::HeatFluxWm2);
        assert_eq!(st.drawn_quantity(), ResultQuantity::HeatFluxWm2);
        assert_eq!(st.quantity_fallback_note(), None);

        // Set custom Heat Flux limits (0 .. 50_000 W/m^2).
        st.set_custom_scale(0.0, 50_000.0);
        let flux_scale = st.resolved_scale().unwrap();
        assert_eq!((flux_scale.low, flux_scale.high, flux_scale.mode), (0.0, 50_000.0, ScaleMode::Custom { low: 0.0, high: 50_000.0 }));

        // Step to earlier frame (1) where Heat Flux is unavailable -> falls back to Temperature.
        // Temperature must auto-scale (20 .. 60 C), NEVER using 0 .. 50_000 W/m^2!
        st.set_active_increment(1);
        assert_eq!(st.quantity, ResultQuantity::HeatFluxWm2, "requested quantity chip stays Heat Flux");
        assert_eq!(st.drawn_quantity(), ResultQuantity::TemperatureC);
        assert_eq!(st.quantity_fallback_note().as_deref(), Some("Showing Temperature — Heat Flux unavailable on this frame"));
        let temp_scale = st.resolved_scale().unwrap();
        assert_eq!(temp_scale.mode, ScaleMode::Auto);
        assert!((temp_scale.low - 20.0).abs() < 1e-3 && (temp_scale.high - 60.0).abs() < 1e-3, "temp auto-scales: {temp_scale:?}");

        // Step back to final frame (2) -> Heat Flux custom limits are automatically restored!
        st.set_active_increment(2);
        assert_eq!(st.drawn_quantity(), ResultQuantity::HeatFluxWm2);
        assert_eq!(st.quantity_fallback_note(), None);
        let flux_restored = st.resolved_scale().unwrap();
        assert_eq!((flux_restored.low, flux_restored.high, flux_restored.mode), (0.0, 50_000.0, ScaleMode::Custom { low: 0.0, high: 50_000.0 }));

        // Now set separate custom limits on Temperature while on fallback frame (1), and step
        // in both directions: each rendered quantity keeps its own independent limits.
        st.set_active_increment(1);
        st.set_custom_scale(25.0, 75.0);
        let temp_custom = st.resolved_scale().unwrap();
        assert_eq!((temp_custom.low, temp_custom.high, temp_custom.mode), (25.0, 75.0, ScaleMode::Custom { low: 25.0, high: 75.0 }));
        st.set_active_increment(2);
        let flux_again = st.resolved_scale().unwrap();
        assert_eq!((flux_again.low, flux_again.high), (0.0, 50_000.0));
        st.set_active_increment(1);
        let temp_again = st.resolved_scale().unwrap();
        assert_eq!((temp_again.low, temp_again.high), (25.0, 75.0));

        // 2. Nonlinear static: Plastic Strain -> von Mises (earlier increment) -> Plastic Strain.
        let mut nl = crate::tests_support::armed_nonlinear_state(&session, "nl-c1", "Bar");
        assert_eq!(nl.active_frame().idx, 2);
        nl.set_quantity(ResultQuantity::PlasticStrain);
        assert_eq!(nl.drawn_quantity(), ResultQuantity::PlasticStrain);
        assert_eq!(nl.quantity_fallback_note(), None);
        nl.set_custom_scale(0.0, 5.0);
        let strain_scale = nl.resolved_scale().unwrap();
        assert_eq!((strain_scale.low, strain_scale.high, strain_scale.mode), (0.0, 5.0, ScaleMode::Custom { low: 0.0, high: 5.0 }));

        // Step to increment 0 (λ = 0.25): Plastic Strain unavailable -> falls back to von Mises.
        nl.set_active_increment(0);
        assert_eq!(nl.quantity, ResultQuantity::PlasticStrain);
        assert_eq!(nl.drawn_quantity(), ResultQuantity::VonMisesAvgMpa);
        assert_eq!(nl.quantity_fallback_note().as_deref(), Some("Showing von Mises (avg) — Plastic Strain unavailable on this frame"));
        let stress_scale = nl.resolved_scale().unwrap();
        assert_eq!(stress_scale.mode, ScaleMode::Auto);
        assert!((stress_scale.low - 20.0).abs() < 1e-3 && (stress_scale.high - 60.0).abs() < 1e-3, "von Mises auto-scales: {stress_scale:?}");

        // Set separate von Mises custom limits on increment 0, then return to increment 2 and back.
        nl.set_custom_scale(10.0, 100.0);
        assert_eq!((nl.resolved_scale().unwrap().low, nl.resolved_scale().unwrap().high), (10.0, 100.0));
        nl.set_active_increment(2);
        assert_eq!(nl.drawn_quantity(), ResultQuantity::PlasticStrain);
        assert_eq!(nl.quantity_fallback_note(), None);
        assert_eq!((nl.resolved_scale().unwrap().low, nl.resolved_scale().unwrap().high), (0.0, 5.0));
        nl.set_active_increment(0);
        assert_eq!(nl.drawn_quantity(), ResultQuantity::VonMisesAvgMpa);
        assert_eq!((nl.resolved_scale().unwrap().low, nl.resolved_scale().unwrap().high), (10.0, 100.0));
    }

    #[test]
    fn sweep_and_optimize_reports_track_study_and_model_staleness_excluding_varied_params() {
        let mut session = Session::new(solidcraft_engine::doc::Document::new("Part"));
        session.execute("parameters.change", &serde_json::json!({"name": "len", "expression": "100 mm"})).unwrap();
        session.execute("parameters.change", &serde_json::json!({"name": "width", "expression": "20 mm"})).unwrap();
        session.execute("solid.box", &serde_json::json!({"length": "len", "width": "width", "height": 10, "body_name": "Bar"})).unwrap();
        session
            .execute(
                "sim.study.create",
                &serde_json::json!({
                    "id": "s1",
                    "name": "Static",
                    "body": "Bar",
                    "constraints": [{"kind": "fixed", "name": "Fix", "face_names": ["F1:-x"]}],
                    "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [100.0, 0.0, 0.0]}],
                }),
            )
            .unwrap();
        session.execute("sim.study.create", &serde_json::json!({"id": "s2", "name": "Other", "body": "Bar"})).unwrap();

        let sweep_report = SweepReport {
            study_id: "s1".into(),
            parameter: "len".into(),
            unit: "mm".into(),
            original_expression: "100 mm".into(),
            points: vec![fx_fea_types::SweepPoint::new(80.0, "80 mm")],
            warnings: Vec::new(),
            provisional_feasibility: false,
        };
        let opt_report = OptimizeReport {
            study_id: "s1".into(),
            study_name: "Static".into(),
            variables: vec![OptimizeVariable { name: "len".into(), min: 50.0, max: 150.0, initial: None }],
            units: vec!["mm".into()],
            objective: OptimizeObjective::MinimizeMass,
            constraints: OptimizeConstraints::default(),
            evaluations: vec![fx_fea_types::OptimizePoint::new(0, vec![80.0], vec!["80 mm".into()])],
            best_index: Some(0),
            converged: true,
            initial_objective: Some(0.08),
            best_objective: Some(0.06),
            warnings: Vec::new(),
            provisional_feasibility: false,
            valid_evaluations: 1,
            termination_reason: None,
        };

        let mut st = State::default();
        st.record_sweep_report(&session, sweep_report.clone());
        st.record_optimize_report(&session, opt_report.clone());
        assert!(!st.is_sweep_report_stale(&session));
        assert!(!st.is_optimize_report_stale(&session));

        // 1. Applying a swept/optimized parameter value keeps both reports current!
        session.execute("parameters.change", &serde_json::json!({"name": "len", "expression": "80 mm"})).unwrap();
        assert!(!st.is_sweep_report_stale(&session), "varying the swept parameter keeps sweep current");
        assert!(!st.is_optimize_report_stale(&session), "varying the driven parameter keeps optimization current");

        // 2. Editing an unrelated study `s2` does not stale `s1`'s reports.
        session.execute("sim.study.update", &serde_json::json!({"id": "s2", "name": "Renamed Other"})).unwrap();
        assert!(!st.is_sweep_report_stale(&session));
        assert!(!st.is_optimize_report_stale(&session));

        // 3. Changing a load on `s1` marks both reports stale!
        session
            .execute(
                "sim.study.update",
                &serde_json::json!({
                    "id": "s1",
                    "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [250.0, 0.0, 0.0]}],
                }),
            )
            .unwrap();
        assert!(st.is_sweep_report_stale(&session), "load edit must mark sweep stale");
        assert!(st.is_optimize_report_stale(&session), "load edit must mark optimization stale");

        // Re-recording under the updated study clears staleness; changing material or non-varied
        // parameter marks them stale again.
        st.record_sweep_report(&session, sweep_report.clone());
        st.record_optimize_report(&session, opt_report.clone());
        assert!(!st.is_sweep_report_stale(&session) && !st.is_optimize_report_stale(&session));

        session.execute("parameters.change", &serde_json::json!({"name": "width", "expression": "30 mm"})).unwrap();
        assert!(st.is_sweep_report_stale(&session), "non-varied parameter edit must mark sweep stale");
        assert!(st.is_optimize_report_stale(&session), "non-varied parameter edit must mark optimization stale");

        // Re-record, then change material assignment -> stale.
        st.record_sweep_report(&session, sweep_report.clone());
        st.record_optimize_report(&session, opt_report.clone());
        session.execute("material.assign", &serde_json::json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        assert!(st.is_sweep_report_stale(&session), "CAD material edit must mark sweep stale");
        assert!(st.is_optimize_report_stale(&session), "CAD material edit must mark optimization stale");

        // 4. Mid-run completion: a job launched before a support edit finishes with its launch
        //    fingerprint and stays marked historical/stale upon acceptance!
        let launch_fp = design_study_fingerprint(&session, "s1", &["len"]);
        session
            .execute(
                "sim.study.update",
                &serde_json::json!({
                    "id": "s1",
                    "constraints": [{"kind": "frictionless", "name": "Slide", "face_names": ["F1:-x"]}],
                }),
            )
            .unwrap();
        #[cfg(not(target_arch = "wasm32"))]
        let (rx, srx) = {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Ok(opt_report)).unwrap();
            let (stx, srx) = std::sync::mpsc::channel();
            stx.send(Ok(sweep_report)).unwrap();
            (rx, srx)
        };
        st.optimize_job = Some(FeaOptimizeJob {
            study_id: "s1".into(),
            session_uid: session.uid,
            doc_revision: session.doc_revision().saturating_sub(1),
            fingerprint: Some(launch_fp.clone()),
            total: 1,
            done: Arc::new(std::sync::atomic::AtomicUsize::new(1)),
            best_bits: Arc::new(std::sync::atomic::AtomicU64::new(0.06f64.to_bits())),
            cancel: CancelHandle::new(),
            #[cfg(not(target_arch = "wasm32"))]
            rx,
            #[cfg(target_arch = "wasm32")]
            immediate: Some(Ok(opt_report)),
        });
        st.sweep_job = Some(FeaSweepJob {
            study_id: "s1".into(),
            parameter: "len".into(),
            session_uid: session.uid,
            doc_revision: session.doc_revision().saturating_sub(1),
            fingerprint: Some(launch_fp),
            total: 1,
            done: Arc::new(std::sync::atomic::AtomicUsize::new(1)),
            cancel: CancelHandle::new(),
            #[cfg(not(target_arch = "wasm32"))]
            rx: srx,
            #[cfg(target_arch = "wasm32")]
            immediate: Some(Ok(sweep_report)),
        });
        let ctx = egui::Context::default();
        tick_optimize(&mut st, session.uid, &ctx);
        tick_sweep(&mut st, session.uid, &ctx);
        assert!(st.optimize_report.is_some() && st.is_optimize_report_stale(&session), "mid-run edited optimization finishes marked stale");
        assert!(st.sweep_report.is_some() && st.is_sweep_report_stale(&session), "mid-run edited sweep finishes marked stale");
    }
}
