//! Floating Simulation (FEA) workspace card rendered through `solidcraft_ui_kit::Container`.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Color32, Id, Rect, RichText, Stroke, Vec2, pos2};
use fx_engine_fea::assembly::{LiveBodyEntry, study_body_label};
use fx_engine_fea::fatigue_cycle::{StressSource, constant_problem, stress_sources, takes_constant_loads};
use fx_engine_fea::fatigue_data::{
    HandbookStrengths, StrengthOrigin, WELD_NOTE, handbook_strengths, shared_handbook_strengths, strength_origin, surface_share, used_endurance_pa,
};
#[cfg(not(target_arch = "wasm32"))]
use fx_fea_types::WireStage;
use fx_fea_types::{
    ConvergenceReport, ConvergenceVerdict, FeaStudy, FeaStudyBody, WireAnalysisType, WireBucklingSummary, WireConstraint, WireContact,
    WireDropVelocityMode, WireError, WireErrorCode, WireFaceRef, WireIncrementPoint, WireLoad, WireLocalMeshSize, WireMaterial, WireMeshQuality,
    WireMeshSettings, WireModalSummary, WireNonlinearSummary, WireStressJumpStats, WireThermalSummary, WireTie, WireTieSuggestion,
    default_reference_temp_c,
};
use fx_fea_types::{
    FatigueSurface, WireFatigueConfig, WireFatigueConstant, WireFatigueScatter, WireFatigueSummary, WireMeanStressCorrection, WireNotchMaterial,
    WireShellSection, WireSnPoint,
};
use fx_fea_types::{ImpactConvergence, SafetyAssessment, SafetyStatus};
use fx_fea_types::{OptimizeObjective, OptimizePoint, OptimizeReport, SweepPoint, SweepReport, WireTopologySummary};
use fx_fea_types::{WireCfdSummary, WireFlowAxis, WireFlowMode, WireSymmetryAxis};
use fx_fea_types::{WireHarmonicPoint, WireHarmonicSummary, WireSurfaceField, WireTimeTempPoint, WireTransientThermalSummary};
use serde_json::{Value, json};
use solidcraft_engine::Session;
use solidcraft_theme::Tokens;
use solidcraft_ui_kit::frame::Side;
use solidcraft_ui_kit::{BackingTooltipExt, Container, Slider, Surface};

use crate::export_job::ExportKind;
use crate::overlay::{
    ContourStyle, OverlayMesh, PaletteChoice, ResultQuantity, SOLID_THRESHOLD_RANGE, ScaleMode, SectionAxis, SectionCut, auto_deform_scale_for_frame,
    banded_rgb, quantity_available, quantity_available_with, section_plane, tidy_solid_threshold,
};
use crate::pins::{PathSample, ProbeHit, fmt_heat_flux, fmt_quantity, fmt_temperature, fmt_value, refresh_probe};
use crate::units::{self, FeaUnit};
use crate::{
    DraftOwner, HeadlineSafetyFactor, PickedFace, ResultStatus, SetupEdit, SetupEditItem, SetupNotice, State, StudyCategory, StudyKind,
    headline_safety_factor, picked_faces,
};

const PANEL_WIDTH: f32 = 312.0;
const CFD_STUDY_TIP: &str = "Model air or water flowing around a fixed part or through a passage. Heat transfer is optional.";
const FATIGUE_CONSTANT_TIP: &str = "Constant loads such as weight or bolt preload contribute only to the mean stress.";
const PROVISIONAL_TIP: &str = "Verify the assumptions and convergence before applying this design.";

struct MaterialPreset {
    short: &'static str,
    label: &'static str,
    young_pa: f64,
    poisson: f64,
    density_kg_m3: f64,
    yield_pa: f64,
    /// Thermal conductivity, W/(m·K).
    conductivity_w_m_k: f64,
    /// Coefficient of thermal expansion, 1/K.
    expansion_1_k: f64,
    /// Specific heat capacity, J/(kg·K).
    specific_heat_j_kg_k: f64,
}

const MATERIAL_PRESETS: &[MaterialPreset] = &[
    MaterialPreset {
        short: "Steel",
        label: "Structural Steel",
        young_pa: 200e9,
        poisson: 0.30,
        density_kg_m3: 7850.0,
        yield_pa: 250e6,
        conductivity_w_m_k: 50.0,
        expansion_1_k: 12e-6,
        specific_heat_j_kg_k: 490.0,
    },
    MaterialPreset {
        short: "Al 6061",
        label: "Aluminum 6061-T6",
        young_pa: 68.9e9,
        poisson: 0.33,
        density_kg_m3: 2700.0,
        yield_pa: 276e6,
        conductivity_w_m_k: 167.0,
        expansion_1_k: 23.6e-6,
        specific_heat_j_kg_k: 896.0,
    },
    MaterialPreset {
        short: "Ti-6Al-4V",
        label: "Titanium Ti-6Al-4V",
        young_pa: 114e9,
        poisson: 0.34,
        density_kg_m3: 4430.0,
        yield_pa: 880e6,
        conductivity_w_m_k: 6.7,
        expansion_1_k: 8.6e-6,
        specific_heat_j_kg_k: 526.0,
    },
    MaterialPreset {
        short: "ABS",
        label: "ABS Plastic",
        young_pa: 2.2e9,
        poisson: 0.35,
        density_kg_m3: 1050.0,
        yield_pa: 40e6,
        conductivity_w_m_k: 0.18,
        expansion_1_k: 90e-6,
        specific_heat_j_kg_k: 1300.0,
    },
];

/// Preset `idx` (steel when out of range) as a complete material: every property any study kind
/// reads, so picking a preset never leaves a property a heated or transient study needs unset.
fn preset_material(idx: usize) -> WireMaterial {
    let p = MATERIAL_PRESETS.get(idx).unwrap_or(&MATERIAL_PRESETS[0]);
    WireMaterial {
        hardening_modulus_pa: None,
        specific_heat_j_kg_k: Some(p.specific_heat_j_kg_k),
        name: p.label.to_owned(),
        young_pa: p.young_pa,
        poisson: p.poisson,
        density_kg_m3: Some(p.density_kg_m3),
        yield_pa: Some(p.yield_pa),
        conductivity_w_m_k: Some(p.conductivity_w_m_k),
        thermal_expansion_1_k: Some(p.expansion_1_k),
        reference_temp_c: None,
    }
}

/// The panel card's left edge in the viewport `rect` (the colour bar sits left of it).
#[must_use]
pub fn card_left(rect: Rect) -> f32 {
    let t = Tokens::get();
    (rect.right() - PANEL_WIDTH - t.space_8).max(rect.left() + t.space_8)
}

fn format_scale(v: f64) -> String {
    if v < 0.05 {
        "0x".to_owned()
    } else if v < 10.0 {
        format!("{v:.1}x")
    } else {
        format!("{v:.0}x")
    }
}

fn format_pct(v: f64) -> String {
    format!("{v:.0}%")
}

fn format_deg(v: f64) -> String {
    format!("{v:.0}°")
}

fn format_mm(v: f64) -> String {
    if v <= 0.01 { "Auto".to_owned() } else { format!("{v:.1} mm") }
}

/// Show the floating Simulation card on the right side of the viewport.
/// Returns `(command_id, params)` actions for the host `SolveApp` to execute.
pub fn show_card(st: &mut State, session: &Session, ui: &mut egui::Ui, rect: Rect) -> Vec<(String, Value)> {
    let mut actions: Vec<(String, Value)> = Vec::new();
    if !st.open {
        return actions;
    }

    // Keep shared controls in English within the FEA card. Dropping the scope
    // restores the host language, including on an early return.
    let _language = (solidcraft_ui_text::language() != "en").then(|| solidcraft_ui_text::scope("en"));
    let t = Tokens::get();
    let top = rect.top() + t.space_8;
    let bottom = (rect.bottom() - t.space_8).max(top + 160.0);
    let left = card_left(rect);
    let right = (rect.right() - t.space_8).max(left + 200.0);
    let bounds = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
    if !bounds.is_positive() || bounds.width() < 200.0 {
        return actions;
    }

    let ctx = ui.ctx().clone();
    // Check the solver once per opening, off the window thread, so a missing or old fea-worker is
    // reported before any setup (closing the panel forgets the result).
    if st.solver_status.is_none() && !st.is_checking_solver() {
        st.recheck_solver(&ctx);
    }
    // Studies this SolidCraft cannot use (a newer schema, malformed metadata) show a banner and
    // no study controls; the stored metadata is left exactly as it is.
    let (studies, studies_problem) = match crate::saved_studies(session) {
        Ok(doc_data) => (doc_data.studies, None),
        Err(problem) => (Vec::new(), Some(problem)),
    };
    if st.pending_delete_study.as_ref().is_some_and(|id| !studies.iter().any(|s| s.id == *id)) {
        st.pending_delete_study = None;
    }
    st.fatigue_drafts.retain(|id, _| studies.iter().any(|s| s.id == *id));
    if st.selected_study_id.as_ref().is_none_or(|id| !studies.iter().any(|s| s.id == *id)) {
        st.selected_study_id = studies.first().map(|s| s.id.clone());
    }

    let bodies: Vec<String> = session.world_state().map(|w| w.bodies.iter().map(|b| b.name.clone()).collect()).unwrap_or_default();
    if st.draft_body.is_empty() || !bodies.iter().any(|b| b == &st.draft_body) {
        st.draft_body = bodies.first().cloned().unwrap_or_default();
    }

    // Hover is re-detected every frame; a change re-keys the setup glyphs on the next tick.
    st.hovered_bc_idx = None;
    st.hovered_load_idx = None;
    st.hovered_tie_idx = None;
    // Sync per-body solved yield strengths for the active result, and keep the single-body
    // `yield_pa` summary in sync (multi-body studies resolve per owning face via `body_yields`).
    st.refresh_yields(session);
    let active_yield =
        st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id)).and_then(|s| crate::study_single_yield_pa(session, s));
    if st.yield_pa != active_yield {
        st.yield_pa = active_yield;
        refresh_probe(st);
    }

    let picked = picked_faces(session);
    let container = Container::floating_card(Surface::Panel);
    let mut close_clicked = false;
    // The study to solve, and whether to bypass its cached result (Re-solve).
    let mut start_solve_study: Option<(FeaStudy, bool)> = None;
    let mut cancel_solve = false;
    let mut recheck_solver = false;
    let mut rebuild_overlay_needed = false;
    let mut trust = TrustActions::default();
    let mut sweep = SweepActions::default();
    let mut optimize = OptimizeActions::default();

    let shown = container
        .area(Id::unique("fx_fea_simulation_panel"))
        .movable(false)
        .order(egui::Order::Middle)
        .fixed_pos(bounds.min)
        .constrain_to(bounds)
        .show(&ctx, |ui| {
            let frame = container.frame(&ctx, t.dialog_body, Side::Right).inner_margin(t.space_8);
            container
                .show_frame(ui, frame, bounds, |ui| {
                    solidcraft_ui_kit::scope(ui, |ui| {
                        ui.set_width(PANEL_WIDTH - 2.0 * t.space_8 - 2.0);
                        ui.set_max_height(bounds.height() - 2.0 * t.space_8);

                        // Header bar with live status badge
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Simulation (FEA)").strong().color(t.text));
                            draw_status_badge(st, ui);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").backing_on_hover_text("Close Simulation panel").clicked() {
                                    close_clicked = true;
                                }
                            });
                        });
                        ui.separator();
                        // Problems that stop Solve or editing, before any setup.
                        show_solver_banner(st, ui, &mut recheck_solver);
                        if let Some(problem) = &studies_problem {
                            show_studies_problem(problem, ui);
                            return;
                        }

                        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                            // 1. Study list + create new
                            show_study_selector(st, session, &studies, &bodies, ui, &mut actions);

                            // 2. Solve bar & results/legend right near the top when results exist
                            if let Some(active) = st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id)) {
                                ui.add_space(t.space_4);
                                let material = crate::solve_material(session, active);
                                let readiness = crate::session_readiness(session, active);
                                let gap = crate::material_gap_of(active, &material);
                                let any_gap = crate::solve_materials(session, active).iter().find_map(|(_, m)| crate::material_gap_of(active, m));
                                let fix = SolveFix { gap, any_gap, material: &material };
                                show_solve_bar(st, active, &readiness, fix, ui, &mut actions, &mut start_solve_study, &mut cancel_solve);
                                show_fallback_material_note(session, active, ui, &mut actions);
                                show_results_section(st, Some(active), ui, &mut rebuild_overlay_needed);
                                show_trust_section(st, active, readiness.is_ok(), ui, &mut trust);
                                show_sweep_section(st, session, active, ui, &mut actions, &mut sweep);
                                show_optimizer_section(st, session, active, ui, &mut actions, &mut optimize);
                                ui.add_space(t.space_4);
                                show_study_editor(st, session, active, &picked, ui, &mut actions);
                            } else {
                                show_results_section(st, None, ui, &mut rebuild_overlay_needed);
                            }
                        });
                    })
                })
                .response
                .rect
        });

    solidcraft_ui_registry::publish_rect("fx_fea:panel", shown.inner);
    st.panel_rect = Some(shown.inner);

    if close_clicked {
        actions.push(("sim.panel".to_owned(), json!({"visible": false})));
    }
    if cancel_solve {
        st.cancel_job();
    }
    if let Some((study, bypass_cache)) = start_solve_study {
        st.start_job_with(session, study, bypass_cache);
        ctx.request_repaint();
    }
    if recheck_solver {
        st.recheck_solver(&ctx);
        ctx.request_repaint();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(action) = trust.file_action
        && let Some(path) = st.revealable_export().map(std::path::Path::to_path_buf)
        && let Err(why) = crate::reveal::run(action, &path)
    {
        st.last_export_notice = Some(why);
        st.export_notice_is_error = true;
    }
    if rebuild_overlay_needed {
        st.rebuild_overlay();
        ctx.request_repaint();
    }
    if trust.converge {
        if let Err(why) = crate::converge_selected(st, session) {
            st.last_converge_error = Some(why);
        }
        ctx.request_repaint();
    }
    if sweep.cancel {
        st.cancel_sweep();
        ctx.request_repaint();
    }
    if sweep.run {
        if let Err(why) = crate::sweep_selected(st, session) {
            st.sweep_error = Some(why);
        }
        ctx.request_repaint();
    }
    if optimize.cancel {
        st.cancel_optimize();
        ctx.request_repaint();
    }
    if optimize.run {
        if let Err(why) = crate::optimize_selected(st, session) {
            st.optimize_error = Some(why);
        }
        ctx.request_repaint();
    }
    // Failures land in the panel's export notice.
    if trust.export_vtu {
        let _ = crate::export_vtu_selected(st);
        ctx.request_repaint();
    }
    if trust.export_all_frames {
        let _ = crate::export_vtu_series_selected(st);
        ctx.request_repaint();
    }
    if trust.export_report {
        let _ = crate::export_report_selected(st, session);
        ctx.request_repaint();
    }
    actions
}

/// Whether the new-study creator (name, type and body) is shown: always while the design has no
/// study, otherwise only after `+ New` opened it (the ribbon's New Study opens it too).
#[must_use]
pub fn new_study_creator_open(st: &State, study_count: usize) -> bool {
    study_count == 0 || st.creating_study || st.focus_new_study
}

/// The short physics badge drawn beside a study's name (e.g. `CFD Airflow`, `Topology`).
#[must_use]
pub fn study_kind_badge(kind: StudyKind) -> &'static str {
    STUDY_TYPES.get(kind.index()).copied().unwrap_or("Study")
}

/// A filled, rounded notice box in the error colours: the panel's top banners.
fn error_banner<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let t = Tokens::get();
    egui::Frame::new()
        .fill(t.form_error_fill)
        .stroke(Stroke::new(1.0, t.form_error))
        .corner_radius(t.radius_sm)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui)
        })
        .inner
}

/// The banner when the solver check found no usable `fea-worker`: what is wrong, that Solve will
/// not work, and Check Again (disabled while a check runs).
fn show_solver_banner(st: &State, ui: &mut egui::Ui, recheck: &mut bool) {
    let Some(text) = st.solver_status.as_ref().and_then(crate::solver_status::SolverStatus::banner) else { return };
    let t = Tokens::get();
    error_banner(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(t.form_error)).wrap());
        ui.horizontal(|ui| {
            let checking = st.is_checking_solver();
            if ui
                .add_enabled(!checking, egui::Button::new("Check Again").small())
                .backing_on_hover_text("Look for fea-worker again (after installing or updating it)")
                .clicked()
            {
                *recheck = true;
            }
            if checking {
                ui.spinner();
            }
        });
    });
    ui.add_space(Tokens::get().space_4);
}

/// The banner shown instead of the study controls when the design's saved studies cannot be
/// used ([`crate::saved_studies`]).
fn show_studies_problem(problem: &crate::StudiesProblem, ui: &mut egui::Ui) {
    let t = Tokens::get();
    error_banner(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(problem.headline).strong().color(t.form_error)).wrap());
        ui.add(egui::Label::new(RichText::new(&problem.detail).size(t.font_small).color(t.text_dim)).wrap());
    });
}

/// A study row asking to confirm its delete: `Delete "<name>"?` with Delete and Cancel.
fn show_delete_confirm(st: &mut State, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        // Right to left: the buttons keep their room and a long name is shortened instead.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Cancel").backing_on_hover_text("Keep the study").clicked() {
                st.pending_delete_study = None;
            }
            let delete = egui::Button::new(RichText::new("Delete").color(t.form_error)).small();
            if ui.add(delete).backing_on_hover_text("Delete the study with its supports, loads and settings").clicked() {
                st.pending_delete_study = None;
                actions.push(("sim.study.delete".to_owned(), json!({"id": study.id})));
            }
            ui.add(egui::Label::new(RichText::new(delete_question(study)).color(t.form_error)).truncate());
        });
    });
}

/// The delete confirmation's question for `study`.
#[must_use]
pub fn delete_question(study: &FeaStudy) -> String {
    format!("Delete \u{201c}{}\u{201d}?", study.name)
}

fn show_study_selector(
    st: &mut State,
    session: &Session,
    studies: &[FeaStudy],
    bodies: &[String],
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Studies").strong().size(t.font_small).color(t.text_dim));
        if !studies.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (text, tip) = if st.creating_study { ("Cancel", "Close the new-study form") } else { ("+ New", "Create another study") };
                if ui.small_button(text).backing_on_hover_text(tip).clicked() {
                    st.creating_study = !st.creating_study;
                }
            });
        }
    });

    if studies.is_empty() {
        ui.label(RichText::new("No studies yet. Create one below.").size(t.font_small).color(t.text_dim));
    } else {
        for study in studies {
            let selected = st.selected_study_id.as_deref() == Some(study.id.as_str());
            if st.pending_delete_study.as_deref() == Some(study.id.as_str()) {
                show_delete_confirm(st, study, ui, actions);
                continue;
            }
            ui.horizontal(|ui| {
                let text = format!("{} ({})", study.name, study.body);
                if ui.selectable_label(selected, text).clicked() {
                    st.selected_study_id = Some(study.id.clone());
                }
                let badge = study_kind_badge(StudyKind::of(&study.analysis));
                ui.label(RichText::new(badge).size(t.font_small).color(if selected { t.accent } else { t.text_dim }))
                    .backing_on_hover_text("The study's physics");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").backing_on_hover_text("Delete study (asks to confirm)").clicked() {
                        st.pending_delete_study = Some(study.id.clone());
                    }
                });
            });
        }
    }

    if !new_study_creator_open(st, studies.len()) {
        show_template_bar(st, session, studies, ui, actions);
        return;
    }
    // The ribbon's New Study asks for the form open as well as focused.
    if st.focus_new_study {
        st.creating_study = true;
    }
    ui.add_space(t.space_4);
    ui.horizontal(|ui| {
        let name = ui.add(egui::TextEdit::singleline(&mut st.draft_study_name).desired_width(120.0).hint_text("Study name"));
        if std::mem::take(&mut st.focus_new_study) {
            name.request_focus();
            name.scroll_to_me(Some(egui::Align::TOP));
        }
        let can_create = !bodies.is_empty() && !st.draft_study_name.trim().is_empty();
        let tip = match st.draft_kind {
            StudyKind::Static => "Create a static FEA study on the body, using its CAD material",
            StudyKind::Modal => "Create a modal (natural frequency) study on the body, using its CAD material",
            StudyKind::Buckling => "Create a linear buckling study on the body, using its CAD material",
            StudyKind::Thermal => "Create a steady thermal study on the body, using its CAD material",
            StudyKind::ThermalStress => "Create a thermal stress study (heat, then the stress of the expansion), using its CAD material",
            StudyKind::Nonlinear => "Create a nonlinear static study (large deformation, plasticity, contact) on the body, using its CAD material",
            StudyKind::TransientThermal => "Create a transient thermal study (temperatures over time) on the body, using its CAD material",
            StudyKind::Harmonic => "Create a harmonic study (vibration amplitude over a frequency sweep) on the body, using its CAD material",
            StudyKind::Topology => "Create a topology optimization study (where material carries the load) on the body, using its CAD material",
            StudyKind::DropTest => "Create a drop test study (the part falls onto a rigid floor) on the body, using its CAD material",
            StudyKind::RandomPsd => "Create a random vibration study (RMS response to a base PSD) on the body, using its CAD material",
            StudyKind::Cfd => CFD_STUDY_TIP,
        };
        if ui.add_enabled(can_create, egui::Button::new("Create")).backing_on_hover_text(tip).clicked() {
            st.creating_study = false;
            let mesh = WireMeshSettings { layers_through_thickness: Some(DEFAULT_LAYERS), ..WireMeshSettings::default() };
            let mut params = json!({
                "name": st.draft_study_name.trim(),
                "body": st.draft_body,
                "material": preset_material(st.draft_material_idx),
                "use_cad_material": true,
                "mesh": mesh
            });
            if st.draft_kind != StudyKind::Static {
                params["analysis"] = json!(st.draft_kind.default_analysis());
            }
            actions.push(("sim.study.create".to_owned(), params));
        }
    });
    {
        let mut idx = st.draft_kind.index();
        let changed = ui.push_id("fx_fea_draft_kind", |ui| study_type_picker(ui, "Type:", &mut idx)).inner;
        if changed {
            let from = default_study_name(st.draft_kind);
            st.draft_kind = StudyKind::from_index(idx);
            // Follow the default name to the new type; a name the user typed stays.
            if st.draft_study_name.trim() == from {
                st.draft_study_name = default_study_name(st.draft_kind).to_owned();
            }
        }
    }
    show_template_bar(st, session, studies, ui, actions);
    if bodies.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Body:").size(t.font_small).color(t.text_dim));
            for b in bodies {
                if ui.selectable_label(st.draft_body == *b, b).clicked() {
                    st.draft_body = b.clone();
                }
            }
        });
    }
}

/// A quick-start preset the Templates dropdown applies to the selected study: its analysis and,
/// for some, a material for a body that has none to solve with. Supports, loads and their faces stay as
/// they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyTemplate {
    /// Linear static.
    BracketStress,
    /// A 1 m drop onto a rigid `+Z` floor, 2 ms of impact.
    DropOneMetre,
    /// External airflow along `+X` at 2 m/s cooling a 10 W part (conjugate heat transfer).
    HeatsinkCht,
    /// Topology optimization keeping 40 % of the volume, the supports' and loads' faces kept.
    LightTopology,
    /// Nonlinear static (small deformation) in quarter-load increments: preload, then service.
    BoltPreload,
}

/// The heatsink template's step limit. Its wind tunnel past a part a few centimetres across runs
/// the subgrid model, so the steady rule judges running means; a 20 mm heated cube settled
/// between 14 000 and 25 000 steps (the general default of 1500 stops long before).
/// A strongly shedding fin array may still stop at the limit, and its results then say so.
pub const HEATSINK_TEMPLATE_STEPS: u32 = 25_000;

impl StudyTemplate {
    /// Every template, in the dropdown's order.
    pub const ALL: [StudyTemplate; 5] = [
        StudyTemplate::BracketStress,
        StudyTemplate::DropOneMetre,
        StudyTemplate::HeatsinkCht,
        StudyTemplate::LightTopology,
        StudyTemplate::BoltPreload,
    ];

    /// The dropdown text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            StudyTemplate::BracketStress => "Bracket Stress Check",
            StudyTemplate::DropOneMetre => "1 m Drop onto Floor",
            StudyTemplate::HeatsinkCht => "Air-Cooled Heatsink (CHT)",
            StudyTemplate::LightTopology => "Light-Weight Topology (40%)",
            StudyTemplate::BoltPreload => "Bolt Preload + Service",
        }
    }

    /// The study kind the template sets.
    #[must_use]
    pub const fn kind(self) -> StudyKind {
        match self {
            StudyTemplate::BracketStress => StudyKind::Static,
            StudyTemplate::DropOneMetre => StudyKind::DropTest,
            StudyTemplate::HeatsinkCht => StudyKind::Cfd,
            StudyTemplate::LightTopology => StudyKind::Topology,
            StudyTemplate::BoltPreload => StudyKind::Nonlinear,
        }
    }

    /// The template's analysis.
    #[must_use]
    pub fn analysis(self) -> WireAnalysisType {
        let mut analysis = self.kind().default_analysis();
        match (&mut analysis, self) {
            (WireAnalysisType::DropTest { drop_height_m, floor_normal, duration_s, .. }, StudyTemplate::DropOneMetre) => {
                *drop_height_m = 1.0;
                *floor_normal = [0.0, 0.0, 1.0];
                *duration_s = 0.002;
            }
            (
                WireAnalysisType::CfdFlow {
                    mode,
                    flow_axis,
                    inlet_velocity_m_s,
                    max_steps,
                    thermal_coupling,
                    inlet_temp_c,
                    solid_heat_power_w,
                    inlet_faces,
                    outlet_faces,
                    ..
                },
                StudyTemplate::HeatsinkCht,
            ) => {
                *mode = WireFlowMode::External;
                *max_steps = HEATSINK_TEMPLATE_STEPS;
                *flow_axis = WireFlowAxis::PlusX;
                *inlet_velocity_m_s = 2.0;
                *thermal_coupling = true;
                *inlet_temp_c = 20.0;
                *solid_heat_power_w = 10.0;
                inlet_faces.clear();
                outlet_faces.clear();
            }
            (WireAnalysisType::TopologyOpt { volume_fraction, penalty, preserve_bc_regions, .. }, StudyTemplate::LightTopology) => {
                *volume_fraction = 0.40;
                *penalty = 3.0;
                *preserve_bc_regions = true;
            }
            (WireAnalysisType::NonlinearStatic { nonlinear_geometry, initial_increment, .. }, StudyTemplate::BoltPreload) => {
                *nonlinear_geometry = false;
                *initial_increment = 0.25;
            }
            _ => {}
        }
        analysis
    }

    /// The [`MATERIAL_PRESETS`] index for a body whose material lacks data the template's analysis
    /// needs, or `None` to leave every material as it is.
    #[must_use]
    pub const fn material_preset(self) -> Option<usize> {
        match self {
            StudyTemplate::BracketStress | StudyTemplate::DropOneMetre => Some(0),
            StudyTemplate::HeatsinkCht => Some(1),
            StudyTemplate::LightTopology | StudyTemplate::BoltPreload => None,
        }
    }
}

/// What applying a template changes.
pub struct TemplateUpdate {
    /// The `sim.study.update` parameters.
    pub params: Value,
    /// Each body whose material it sets, with that material's name.
    pub materials: Vec<(String, String)>,
}

/// Applies `template` to `study`: the kind switch's clean-up ([`kind_switch_params`]) and the
/// template's analysis. A body keeps the material it is solved with, the design's or the study's own,
/// when that has the data the analysis needs. Otherwise it gets the design's, or without a usable one
/// there the template's ([`StudyTemplate::material_preset`]). The supports, loads and their face
/// references are untouched.
#[must_use]
pub fn template_update(session: &Session, study: &FeaStudy, template: StudyTemplate) -> TemplateUpdate {
    let mut params = kind_switch_params(study, template.kind());
    let target = FeaStudy { analysis: template.analysis(), ..study.clone() };
    params["analysis"] = json!(target.analysis);
    let mut materials = Vec::new();
    let Some(preset) = template.material_preset() else { return TemplateUpdate { params, materials } };
    let has_data = |m: &WireMaterial| crate::material_gap_of(&target, m).is_none();
    // Whether a body follows the design's material, and else its own one, where that changes.
    let choose = |world: Option<&str>, use_cad: bool, own: &WireMaterial| {
        let cad = crate::body_cad_material(session, world?).material.filter(has_data);
        match cad {
            Some(_) if use_cad => None,
            _ if !use_cad && has_data(own) => None,
            Some(cad) => Some((true, cad)),
            None => Some((false, preset_material(preset))),
        }
    };
    if study.is_multibody() {
        let live = fx_engine_fea::assembly::list_live_bodies(&session.doc, &session.model.state());
        let mut bodies = study.bodies.clone();
        for (i, body) in bodies.iter_mut().enumerate() {
            let world = live.iter().find(|e| e.key == body.key).map(|e| e.world_name.as_str());
            let own = body.material.as_ref().unwrap_or(&study.material);
            let Some((use_cad, material)) = choose(world, body.use_cad_material, own) else { continue };
            materials.push((study_body_label(study, i), material.name.clone()));
            body.use_cad_material = use_cad;
            if !use_cad {
                body.material = Some(material);
            }
        }
        if !materials.is_empty() {
            params["bodies"] = json!(bodies);
        }
    } else {
        let world = crate::single_body_world(session, study);
        if let Some((use_cad, material)) = choose(world.as_deref(), study.use_cad_material, &study.material) {
            materials.push((world.unwrap_or_default(), material.name.clone()));
            params["use_cad_material"] = json!(use_cad);
            if !use_cad {
                params["material"] = json!(material);
            }
        }
    }
    TemplateUpdate { params, materials }
}

/// The setup notice of a template that set `materials` ([`TemplateUpdate::materials`]), if it set any.
fn template_notice(materials: &[(String, String)]) -> Option<String> {
    let set: Vec<String> = materials.iter().map(|(body, material)| format!("{body}: {material}")).collect();
    (!set.is_empty()).then(|| format!("The template set the material, because data this study needs was missing: {}", set.join("; ")))
}

/// The Templates dropdown's entries: a prompt, then [`StudyTemplate::ALL`]'s labels.
const TEMPLATE_CHOICES: [&str; 6] = [
    "Choose a template…",
    StudyTemplate::BracketStress.label(),
    StudyTemplate::DropOneMetre.label(),
    StudyTemplate::HeatsinkCht.label(),
    StudyTemplate::LightTopology.label(),
    StudyTemplate::BoltPreload.label(),
];

/// The quick-start Templates dropdown: applies a preset to the selected study (disabled until
/// one is selected).
fn show_template_bar(st: &mut State, session: &Session, studies: &[FeaStudy], ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let selected = st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id));
    ui.horizontal(|ui| {
        ui.label(RichText::new("Templates:").size(t.font_small).color(t.text_dim));
        ui.add_enabled_ui(selected.is_some(), |ui| {
            let mut idx = 0;
            let resp = solidcraft_ui_kit::dropdown(ui, "fx_fea_templates", &mut idx, &TEMPLATE_CHOICES);
            let resp = resp.backing_on_hover_text(
                "Set the selected study up from a preset; its supports, loads and faces stay, and so does a material that has the data",
            );
            if resp.changed()
                && let Some(template) = idx.checked_sub(1).and_then(|i| StudyTemplate::ALL.get(i))
                && let Some(study) = selected
            {
                let update = template_update(session, study, *template);
                if let Some(text) = template_notice(&update.materials) {
                    st.setup_notice = Some(SetupNotice { study_id: study.id.clone(), text });
                }
                actions.push(("sim.study.update".to_owned(), update.params));
            }
        });
    });
}

/// The study type picker: a row of group chips ([`StudyCategory`]), then the chosen group's
/// kinds. Picking a group shows its kinds, switching to its first kind unless the current one is
/// already in it; each row is at most four short chips, so nothing overflows the panel. `idx` is
/// a [`StudyKind::index`]. Returns whether the kind changed.
fn study_type_picker(ui: &mut egui::Ui, label: &str, idx: &mut usize) -> bool {
    let t = Tokens::get();
    let current = StudyKind::from_index(*idx);
    let group = StudyCategory::of(current);
    let mut next = current;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
        for cat in StudyCategory::ALL {
            let tip = match cat {
                StudyCategory::Structural => "Static, nonlinear, buckling and topology studies",
                StudyCategory::Dynamics => "Modal, harmonic, random vibration and drop test studies",
                StudyCategory::Thermal => "Steady thermal, thermal stress and transient thermal studies",
                StudyCategory::Fluids => CFD_STUDY_TIP,
            };
            if ui.selectable_label(group == cat, RichText::new(cat.label()).size(t.font_small).strong()).backing_on_hover_text(tip).clicked() {
                next = cat.pick(current);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.add_space(t.space_8);
        for kind in StudyCategory::of(next).kinds() {
            let name = STUDY_TYPES.get(kind.index()).copied().unwrap_or("Study");
            if ui.selectable_label(next == *kind, RichText::new(name).size(t.font_small)).clicked() {
                next = *kind;
            }
        }
    });
    let changed = next != current;
    *idx = next.index();
    changed
}

/// The study type picker's kind names, in [`StudyKind::ALL`]'s order.
const STUDY_TYPES: &[&str] = &[
    "Static",
    "Modal",
    "Buckling",
    "Thermal",
    "Thermal Stress",
    "Nonlinear",
    "Transient",
    "Harmonic",
    "Topology",
    "Drop Test",
    "Random PSD",
    "CFD Airflow",
];
/// Default names of a new study of each type.
pub const STATIC_STUDY_NAME: &str = "Static Study";
pub const MODAL_STUDY_NAME: &str = "Modal Study";
pub const BUCKLING_STUDY_NAME: &str = "Buckling Study";
pub const THERMAL_STUDY_NAME: &str = "Thermal Study";
pub const THERMAL_STRESS_STUDY_NAME: &str = "Thermal Stress Study";
pub const NONLINEAR_STUDY_NAME: &str = "Nonlinear Study";
pub const TRANSIENT_THERMAL_STUDY_NAME: &str = "Transient Thermal Study";
pub const HARMONIC_STUDY_NAME: &str = "Harmonic Study";
pub const TOPOLOGY_STUDY_NAME: &str = "Topology Study";
pub const DROP_TEST_STUDY_NAME: &str = "Drop Test";
pub const RANDOM_PSD_STUDY_NAME: &str = "Random Vibration Study";
pub const CFD_STUDY_NAME: &str = "CFD Airflow Study";

/// The default name of a new study of `kind`.
#[must_use]
pub const fn default_study_name(kind: StudyKind) -> &'static str {
    match kind {
        StudyKind::Static => STATIC_STUDY_NAME,
        StudyKind::Modal => MODAL_STUDY_NAME,
        StudyKind::Buckling => BUCKLING_STUDY_NAME,
        StudyKind::Thermal => THERMAL_STUDY_NAME,
        StudyKind::ThermalStress => THERMAL_STRESS_STUDY_NAME,
        StudyKind::Nonlinear => NONLINEAR_STUDY_NAME,
        StudyKind::TransientThermal => TRANSIENT_THERMAL_STUDY_NAME,
        StudyKind::Harmonic => HARMONIC_STUDY_NAME,
        StudyKind::Topology => TOPOLOGY_STUDY_NAME,
        StudyKind::DropTest => DROP_TEST_STUDY_NAME,
        StudyKind::RandomPsd => RANDOM_PSD_STUDY_NAME,
        StudyKind::Cfd => CFD_STUDY_NAME,
    }
}
/// Most modes the panel's stepper asks for (`sim.study.update` accepts up to 64).
pub const MAX_PANEL_MODES: u32 = 24;
/// Animation speed choices, as multiples of the default speed.
const SPEED_CHOICES: [(&str, f32); 3] = [("0.5×", 0.5), ("1×", 1.0), ("2×", 2.0)];

/// Through-thickness element layers a new study asks for.
const DEFAULT_LAYERS: f64 = 2.0;
const LAYER_CHOICES: [&str; 4] = ["1", "2", "3", "4"];

/// Support kinds the builder offers, in its dropdown's order.
pub const BC_KINDS: [&str; 5] = ["Fixed", "Frictionless", "Symmetry", "Pin (Cyl)", "Displacement"];
/// Load kinds the builder offers, in its dropdown's order.
pub const LOAD_KINDS: [&str; 6] = ["Force", "Pressure", "Torque / Remote", "Bearing", "Gravity", "Centrifugal"];
/// Thermal conditions and loads the thermal section adds, in its buttons' order.
pub const THERMAL_KINDS: &[&str] = &["Temperature", "Heat Flux", "Convection", "Heat Gen"];

/// A thermal condition (a fixed temperature, stored with the supports) or a thermal load (heat
/// flux, convection or heat generation, stored with the loads).
#[derive(Debug, Clone, PartialEq)]
pub enum ThermalItem {
    Constraint(WireConstraint),
    Load(WireLoad),
}

/// A new thermal item of kind `kind` ([`THERMAL_KINDS`]) with typical values and no faces yet:
/// 100 °C, 10 kW/m² in, still air (25 W/(m²·K) at 20 °C) or 1 MW/m³ over the whole study.
#[must_use]
pub fn thermal_template(kind: usize) -> ThermalItem {
    let (name, face_names, face_refs) = (String::new(), Vec::new(), Vec::new());
    match kind {
        1 => ThermalItem::Load(WireLoad::HeatFlux { name, face_names, face_refs, flux_w_m2: 1e4 }),
        2 => ThermalItem::Load(WireLoad::Convection { name, face_names, face_refs, film_w_m2_k: 25.0, ambient_temp_c: 20.0 }),
        3 => ThermalItem::Load(WireLoad::HeatGeneration { name, body: None, power_w_m3: 1e6 }),
        _ => ThermalItem::Constraint(WireConstraint::Temperature { name, face_names, face_refs, temperature_c: 100.0 }),
    }
}
/// A new support of kind `kind` ([`BC_KINDS`]) with typical parameters and no faces yet.
#[must_use]
pub fn bc_template(kind: usize) -> WireConstraint {
    let (name, face_names, face_refs) = (String::new(), Vec::new(), Vec::new());
    match kind {
        1 => WireConstraint::Frictionless { name, face_names, face_refs },
        2 => WireConstraint::Symmetry { name, face_names, face_refs, normal: None },
        3 => WireConstraint::Cylindrical {
            name,
            face_names,
            face_refs,
            origin_m: None,
            axis: None,
            radial_m: Some(0.0),
            axial_m: Some(0.0),
            tangential_m: None,
        },
        4 => WireConstraint::Displacement { name, face_names, face_refs, values_m: [Some(0.0), None, None] },
        _ => WireConstraint::Fixed { name, face_names, face_refs },
    }
}

/// A new load of kind `kind` ([`LOAD_KINDS`]) with typical parameters and no faces yet.
#[must_use]
pub fn load_template(kind: usize) -> WireLoad {
    let (name, face_names, face_refs) = (String::new(), Vec::new(), Vec::new());
    match kind {
        1 => WireLoad::Pressure { name, face_names, face_refs, pressure_pa: 1e6 },
        2 => WireLoad::RemoteLoad { name, face_names, face_refs, point_m: None, force_n: [0.0; 3], moment_n_m: [0.0, 0.0, 10.0] },
        3 => WireLoad::BearingLoad { name, face_names, face_refs, origin_m: None, axis: None, force_n: [0.0, -1000.0, 0.0] },
        4 => WireLoad::Gravity { name, acceleration_m_s2: [0.0, 0.0, -9.80665] },
        5 => WireLoad::Centrifugal { name, angular_velocity_rad_s: rpm_to_rad_s(1000.0), point_m: [0.0; 3], axis: [0.0, 0.0, 1.0] },
        _ => WireLoad::ForceOnFaces { name, face_names, face_refs, force_n: [1000.0, 0.0, 0.0] },
    }
}

fn bc_kind_index(c: &WireConstraint) -> usize {
    match c {
        WireConstraint::Fixed { .. } => 0,
        WireConstraint::Frictionless { .. } => 1,
        WireConstraint::Symmetry { .. } => 2,
        WireConstraint::Cylindrical { .. } => 3,
        WireConstraint::Displacement { .. } => 4,
        // Not offered by the support builder.
        WireConstraint::Temperature { .. } => usize::MAX,
    }
}

fn load_kind_index(l: &WireLoad) -> usize {
    match l {
        WireLoad::ForceOnFaces { .. } => 0,
        WireLoad::Pressure { .. } => 1,
        WireLoad::RemoteLoad { .. } => 2,
        WireLoad::BearingLoad { .. } => 3,
        WireLoad::Gravity { .. } => 4,
        WireLoad::Centrifugal { .. } => 5,
        // Not offered by the load builder.
        WireLoad::HeatFlux { .. } | WireLoad::Convection { .. } | WireLoad::HeatGeneration { .. } => usize::MAX,
    }
}

/// A face-bound item's faces: display names and (multi-body) face references.
type FacesMut<'a> = (&'a mut Vec<String>, &'a mut Vec<WireFaceRef>);

fn constraint_parts_mut(c: &mut WireConstraint) -> (&mut String, FacesMut<'_>) {
    match c {
        WireConstraint::Fixed { name, face_names, face_refs }
        | WireConstraint::Displacement { name, face_names, face_refs, .. }
        | WireConstraint::Frictionless { name, face_names, face_refs }
        | WireConstraint::Symmetry { name, face_names, face_refs, .. }
        | WireConstraint::Cylindrical { name, face_names, face_refs, .. }
        | WireConstraint::Temperature { name, face_names, face_refs, .. } => (name, (face_names, face_refs)),
    }
}

fn load_parts_mut(l: &mut WireLoad) -> (&mut String, Option<FacesMut<'_>>) {
    match l {
        WireLoad::ForceOnFaces { name, face_names, face_refs, .. }
        | WireLoad::Pressure { name, face_names, face_refs, .. }
        | WireLoad::RemoteLoad { name, face_names, face_refs, .. }
        | WireLoad::BearingLoad { name, face_names, face_refs, .. }
        | WireLoad::HeatFlux { name, face_names, face_refs, .. }
        | WireLoad::Convection { name, face_names, face_refs, .. } => (name, Some((face_names, face_refs))),
        WireLoad::Gravity { name, .. } | WireLoad::Centrifugal { name, .. } | WireLoad::HeatGeneration { name, .. } => (name, None),
    }
}

fn rpm_to_rad_s(rpm: f64) -> f64 {
    rpm * std::f64::consts::TAU / 60.0
}

fn rad_s_to_rpm(w: f64) -> f64 {
    w * 60.0 / std::f64::consts::TAU
}

fn fmt_vec(v: [f64; 3], factor: f64) -> String {
    format!("[{}, {}, {}]", fmt_num(v[0] * factor), fmt_num(v[1] * factor), fmt_num(v[2] * factor))
}

fn fmt_num(v: f64) -> String {
    if v == 0.0 || (v.abs() >= 0.01 && v.abs() < 1e5) { format!("{}", (v * 100.0).round() / 100.0) } else { format!("{v:.2e}") }
}

/// A one-line summary of a support for its row.
#[must_use]
pub fn describe_constraint(c: &WireConstraint) -> String {
    let (name, faces) = fx_engine_fea::constraint_faces(c);
    let detail = match c {
        WireConstraint::Fixed { .. } => "Fixed".to_owned(),
        WireConstraint::Frictionless { .. } => "Frictionless".to_owned(),
        WireConstraint::Symmetry { .. } => "Symmetry".to_owned(),
        WireConstraint::Cylindrical { radial_m, axial_m, tangential_m, .. } => {
            let held: Vec<&str> =
                [(radial_m, "R"), (axial_m, "A"), (tangential_m, "T")].iter().filter(|(v, _)| v.is_some()).map(|(_, l)| *l).collect();
            format!("Pin {}", held.join(""))
        }
        WireConstraint::Displacement { values_m, .. } => {
            let axis = |v: Option<f64>| v.map_or_else(|| "free".to_owned(), |m| fmt_num(m * 1e3));
            format!("Disp [{}, {}, {}] mm", axis(values_m[0]), axis(values_m[1]), axis(values_m[2]))
        }
        WireConstraint::Temperature { temperature_c, .. } => format!("Temp {} °C", fmt_num(*temperature_c)),
    };
    format!("{detail} `{name}`: {}", faces.join(", "))
}

/// A one-line summary of a load for its row.
#[must_use]
pub fn describe_load(l: &WireLoad) -> String {
    describe_load_in(l, &[])
}

/// A one-line summary of a load for its row, naming a heat generation's body by `labels`.
fn describe_load_in(l: &WireLoad, labels: &[String]) -> String {
    let faces = fx_engine_fea::load_faces(l).map(|(_, f)| format!(": {}", f.join(", "))).unwrap_or_default();
    match l {
        WireLoad::ForceOnFaces { name, force_n, .. } => format!("Force `{name}` {} N{faces}", fmt_vec(*force_n, 1.0)),
        WireLoad::Pressure { name, pressure_pa, .. } => format!("Pressure `{name}` {} MPa{faces}", fmt_num(pressure_pa * 1e-6)),
        WireLoad::RemoteLoad { name, force_n, moment_n_m, .. } => {
            format!("Remote `{name}` F {} N, M {} N·m{faces}", fmt_vec(*force_n, 1.0), fmt_vec(*moment_n_m, 1.0))
        }
        WireLoad::BearingLoad { name, force_n, .. } => format!("Bearing `{name}` {} N{faces}", fmt_vec(*force_n, 1.0)),
        WireLoad::Gravity { name, acceleration_m_s2 } => format!("Gravity `{name}` {} m/s²", fmt_vec(*acceleration_m_s2, 1.0)),
        WireLoad::Centrifugal { name, angular_velocity_rad_s, .. } => {
            format!("Centrifugal `{name}` {} rpm", fmt_num(rad_s_to_rpm(*angular_velocity_rad_s)))
        }
        WireLoad::HeatFlux { name, flux_w_m2, .. } => format!("Heat flux `{name}` {}{faces}", fmt_heat_flux(*flux_w_m2 as f32)),
        WireLoad::Convection { name, film_w_m2_k, ambient_temp_c, .. } => {
            format!("Convection `{name}` h {} W/(m²·K) at {} °C{faces}", fmt_num(*film_w_m2_k), fmt_num(*ambient_temp_c))
        }
        WireLoad::HeatGeneration { name, body, power_w_m3 } => {
            let on = body.map_or_else(String::new, |b| {
                let label = usize::try_from(b).ok().and_then(|i| labels.get(i)).map_or_else(|| format!("body #{b}"), Clone::clone);
                format!(" in {label}")
            });
            format!("Heat gen `{name}` {} kW/m³{on}", fmt_num(power_w_m3 * 1e-3))
        }
    }
}

/// Per-`(study_id, control_id)` draft values held across frames while dragging deferred-commit
/// numeric controls (stored on [`State::drag_drafts`]).
type DragDrafts = BTreeMap<(String, String), f64>;

/// Fatigue settings as typed that cannot be used yet. They wait here with a warning, so a new row
/// starts empty instead of with an invented value and nothing half done reaches the study.
#[derive(Debug, Clone, PartialEq)]
pub struct FatigueDraft {
    /// The study's settings they were typed for, `None` while its fatigue evaluation is off. The draft ends
    /// when something else changes those, such as an undo.
    base: Option<WireFatigueConfig>,
    /// A new evaluation that waits for its strengths (0: not typed yet).
    new: Option<WireFatigueConfig>,
    /// Points that are no usable curve yet, or none for a curve that cannot go yet.
    points: Option<Vec<WireSnPoint>>,
    /// A design curve without a usable number of tests.
    scatter: Option<WireFatigueScatter>,
}

/// Fatigue drafts by study id (stored on [`State::fatigue_drafts`]).
type FatigueDrafts = BTreeMap<String, FatigueDraft>;

/// Run a deferred-commit numeric widget (`DragValue` or slider) backed by `drafts` keyed by
/// `(study_id, control_id)`.
///
/// While dragging, stores the live dragged value in `drafts` and feeds it back on every frame so
/// the widget never reverts to the unmodified `saved` value on release; on release (`drag_stopped`),
/// focus loss with a pending draft, or a non-drag change (e.g. typed Enter), commits the final
/// finite value once if it differs from `saved` and clears the draft entry. Pressing Escape
/// discards the draft.
fn deferred_number_edit(
    drafts: &mut DragDrafts,
    study_id: &str,
    control_id: &str,
    saved: f64,
    ui: &mut egui::Ui,
    widget: impl FnOnce(&mut egui::Ui, &mut f64) -> egui::Response,
) -> Option<f64> {
    let existing = if drafts.is_empty() { None } else { drafts.get(&(study_id.to_owned(), control_id.to_owned())).copied() };
    let had_draft = existing.is_some();
    let mut current = existing.filter(|v| v.is_finite()).unwrap_or(saved);
    let resp = widget(ui, &mut current);
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        if had_draft {
            drafts.remove(&(study_id.to_owned(), control_id.to_owned()));
        }
        return None;
    }
    if resp.dragged() {
        if current.is_finite() {
            drafts.insert((study_id.to_owned(), control_id.to_owned()), current);
        }
        return None;
    }
    if resp.drag_stopped() {
        let removed = if had_draft { drafts.remove(&(study_id.to_owned(), control_id.to_owned())) } else { None };
        let final_val = if current.is_finite() { current } else { removed.unwrap_or(saved) };
        return (final_val.is_finite() && final_val != saved).then_some(final_val);
    }
    if resp.changed() {
        if had_draft {
            drafts.remove(&(study_id.to_owned(), control_id.to_owned()));
        }
        return (current.is_finite() && current != saved).then_some(current);
    }
    if had_draft && (resp.lost_focus() || (!resp.has_focus() && !ui.input(|i| i.pointer.any_down()))) {
        let final_val = drafts.remove(&(study_id.to_owned(), control_id.to_owned())).unwrap_or(current);
        return (final_val.is_finite() && final_val != saved).then_some(final_val);
    }
    None
}

/// Deferred-commit integer `DragValue` backed by [`deferred_number_edit`].
fn deferred_u32_edit(
    drafts: &mut DragDrafts,
    study_id: &str,
    control_id: &str,
    saved: u32,
    range: std::ops::RangeInclusive<u32>,
    speed: f64,
    ui: &mut egui::Ui,
) -> Option<u32> {
    let v = deferred_number_edit(drafts, study_id, control_id, f64::from(saved), ui, |ui, val| {
        let mut n = val.round().clamp(f64::from(*range.start()), f64::from(*range.end())) as u32;
        let resp = ui.add(egui::DragValue::new(&mut n).speed(speed).range(range.clone()));
        *val = f64::from(n);
        resp
    })?;
    let n = v.round().clamp(f64::from(*range.start()), f64::from(*range.end())) as u32;
    (n != saved).then_some(n)
}

/// egui parses the displayed number on focus loss. Use the shortest decimal
/// that preserves the saved value, even for air viscosity (0.00001825 Pa·s).
fn unit_number(value: &mut f64, speed: f64) -> egui::DragValue<'_> {
    egui::DragValue::new(value)
        .speed(speed)
        .custom_formatter(|v, _| if v != 0.0 && (v.abs() < 1e-9 || v.abs() >= 1e10) { format!("{v:e}") } else { v.to_string() })
}

/// Adds a `DragValue` for a quantity shown in `unit`. Typed text goes through the unit parser, so `2 in`
/// reads as 50.8 in a millimetre field. A physical quantity says what it accepts on hover; a dimensionless
/// one (`Scalar`) parses but needs no hint, and `None` keeps egui's plain number parser.
fn unit_drag_value<'a>(
    ui: &mut egui::Ui,
    dv: egui::DragValue<'a>,
    unit: Option<FeaUnit>,
    doc: Option<&'a solidcraft_engine::doc::Document>,
) -> egui::Response {
    let Some(unit) = unit else { return ui.add(dv) };
    // A numeric prefix can be valid on its own but have a different scale or
    // dimension once the user finishes typing the unit. Commit only the full input.
    let dv = dv.update_while_editing(false);
    // egui can signal focus loss again on the next pass. Ignore the text it
    // retained on Escape so a cancelled edit cannot be applied a frame later.
    let cancelled = ui.next_auto_id().with("fx_cancelled_number");
    let discard = ui.data_mut(|data| data.remove_temp::<()>(cancelled).is_some());
    let resp = ui.add(if discard { dv.custom_parser(|_| None) } else { dv.custom_parser(units::parser(unit, doc)) });
    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.data_mut(|data| data.insert_temp(cancelled, ()));
    }
    if unit == FeaUnit::Scalar { resp } else { resp.backing_on_hover_text(units::INPUT_HINT) }
}

/// Three drag values for a vector shown in display units (`factor` display units per SI unit).
fn vec3_editor(ui: &mut egui::Ui, label: &str, unit: &str, v: &mut [f64; 3], factor: f64, speed: f64) -> bool {
    let t = Tokens::get();
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{label} ({unit}):")).size(t.font_small).color(t.text_dim));
        for (k, axis) in ["X:", "Y:", "Z:"].iter().enumerate() {
            let mut shown = v[k] * factor;
            let field = unit_number(&mut shown, speed).prefix(*axis);
            if unit_drag_value(ui, field, FeaUnit::from_display(unit), None).changed() && shown.is_finite() {
                v[k] = shown / factor;
                changed = true;
            }
        }
    });
    changed
}

/// One drag value shown in display units.
fn scalar_editor(ui: &mut egui::Ui, label: &str, v: &mut f64, factor: f64, speed: f64, unit: FeaUnit) -> bool {
    let t = Tokens::get();
    let mut shown = *v * factor;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
        let field = unit_number(&mut shown, speed);
        if unit_drag_value(ui, field, Some(unit), None).changed() && shown.is_finite() {
            *v = shown / factor;
            changed = true;
        }
    });
    changed
}

/// An optional held value (`Some(0)` = held at zero) as a checkbox.
fn hold_toggle(ui: &mut egui::Ui, label: &str, v: &mut Option<f64>) {
    let mut held = v.is_some();
    if ui.checkbox(&mut held, label).changed() {
        *v = held.then_some(v.unwrap_or(0.0));
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get();
    ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(t.text_dim)).wrap());
}

/// The parameter fields of a support (not its name or faces).
fn constraint_params(ui: &mut egui::Ui, c: &mut WireConstraint) {
    match c {
        WireConstraint::Fixed { .. } => hint(ui, "Holds every translation of the faces."),
        WireConstraint::Frictionless { .. } => hint(ui, "Holds the faces' normal motion; they slide freely in their plane."),
        WireConstraint::Symmetry { normal, .. } => {
            hint(ui, "Mirror plane: no motion across the faces.");
            if let Some(n) = normal {
                vec3_editor(ui, "Normal", "-", n, 1.0, 0.01);
            }
        }
        WireConstraint::Cylindrical { radial_m, axial_m, tangential_m, .. } => {
            ui.horizontal(|ui| {
                hold_toggle(ui, "Radial", radial_m);
                hold_toggle(ui, "Axial", axial_m);
                hold_toggle(ui, "Tangential", tangential_m);
            });
        }
        WireConstraint::Displacement { values_m, .. } => {
            let t = Tokens::get();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Disp (mm):").size(t.font_small).color(t.text_dim));
                for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
                    let slot = &mut values_m[k];
                    let mut held = slot.is_some();
                    if ui.checkbox(&mut held, *axis).changed() {
                        *slot = held.then_some(slot.unwrap_or(0.0));
                    }
                    if let Some(m) = slot {
                        let mut mm = *m * 1e3;
                        let field = unit_number(&mut mm, 0.01);
                        if unit_drag_value(ui, field, Some(FeaUnit::Mm), None).changed() && mm.is_finite() {
                            *m = mm * 1e-3;
                        }
                    }
                }
            });
        }
        WireConstraint::Temperature { temperature_c, .. } => {
            scalar_editor(ui, "T (°C):", temperature_c, 1.0, 1.0, FeaUnit::TempC);
            hint(ui, "Holds the faces at this temperature.");
        }
    }
}

/// The parameter fields of a load (not its name or faces).
fn load_params(ui: &mut egui::Ui, l: &mut WireLoad) {
    match l {
        WireLoad::ForceOnFaces { force_n, .. } => {
            vec3_editor(ui, "F", "N", force_n, 1.0, 10.0);
        }
        WireLoad::Pressure { pressure_pa, .. } => {
            scalar_editor(ui, "P (MPa):", pressure_pa, 1e-6, 0.1, FeaUnit::PressureMPa);
        }
        WireLoad::RemoteLoad { point_m, force_n, moment_n_m, .. } => {
            let mut at_faces = point_m.is_none();
            if ui.checkbox(&mut at_faces, "At the faces' centre").changed() {
                *point_m = if at_faces { None } else { Some([0.0; 3]) };
            }
            if let Some(p) = point_m {
                vec3_editor(ui, "Point", "mm", p, 1e3, 1.0);
            }
            vec3_editor(ui, "F", "N", force_n, 1.0, 10.0);
            vec3_editor(ui, "M", "N·m", moment_n_m, 1.0, 1.0);
        }
        WireLoad::BearingLoad { force_n, .. } => {
            vec3_editor(ui, "F", "N", force_n, 1.0, 10.0);
            hint(ui, "Spread over the loaded half of the bore.");
        }
        WireLoad::Gravity { acceleration_m_s2, .. } => {
            vec3_editor(ui, "g", "m/s²", acceleration_m_s2, 1.0, 0.1);
        }
        WireLoad::Centrifugal { angular_velocity_rad_s, point_m, axis, .. } => {
            scalar_editor(ui, "Speed (rpm):", angular_velocity_rad_s, 60.0 / std::f64::consts::TAU, 10.0, FeaUnit::Rpm);
            vec3_editor(ui, "Axis", "-", axis, 1.0, 0.01);
            vec3_editor(ui, "Through", "mm", point_m, 1e3, 1.0);
        }
        WireLoad::HeatFlux { flux_w_m2, .. } => {
            scalar_editor(ui, "q (kW/m²):", flux_w_m2, 1e-3, 0.1, FeaUnit::HeatFluxKwM2);
            hint(ui, "Positive heats the faces; negative draws heat out.");
        }
        WireLoad::Convection { film_w_m2_k, ambient_temp_c, .. } => {
            scalar_editor(ui, "h (W/(m²·K)):", film_w_m2_k, 1.0, 1.0, FeaUnit::ConvectionWm2K);
            scalar_editor(ui, "T ambient (°C):", ambient_temp_c, 1.0, 1.0, FeaUnit::TempC);
        }
        WireLoad::HeatGeneration { power_w_m3, .. } => {
            scalar_editor(ui, "Q (kW/m³):", power_w_m3, 1e-3, 10.0, FeaUnit::HeatGenKwM3);
        }
    }
}

/// Which body a heat generation heats: every body (`None`) or one, by its label.
fn heat_body_selector(ui: &mut egui::Ui, body: &mut Option<u32>, labels: &[String]) {
    if labels.len() < 2 {
        return;
    }
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Body:").size(t.font_small).color(t.text_dim));
        if ui.selectable_label(body.is_none(), "All").clicked() {
            *body = None;
        }
        for (i, label) in labels.iter().enumerate() {
            let Ok(index) = u32::try_from(i) else { continue };
            if ui.selectable_label(*body == Some(index), label).clicked() {
                *body = Some(index);
            }
        }
    });
}

/// Picked face names on `body`, and a short summary of them.
fn picked_on(picked: &[PickedFace], body: &str) -> Vec<String> {
    picked.iter().filter(|f| f.body == body).map(|f| f.face_name.clone()).collect()
}

/// The picked faces a study can bind: face names (on its body, for a single-body study) and, for
/// a multi-body study, face references on its bodies (matched by stable key, never by name).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picks {
    pub names: Vec<String>,
    pub refs: Vec<WireFaceRef>,
    /// The study's body labels, to show references.
    pub labels: Vec<String>,
}

impl Picks {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Bind an item's faces to these picks.
    fn apply(&self, names: &mut Vec<String>, refs: &mut Vec<WireFaceRef>) {
        names.clone_from(&self.names);
        refs.clone_from(&self.refs);
    }

    /// The distinct bodies the references fall on.
    fn bodies(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for r in &self.refs {
            if !out.contains(&r.body) {
                out.push(r.body);
            }
        }
        out
    }
}

/// `Body :: face` for a face reference of a study with body labels `labels`.
fn ref_label(labels: &[String], r: &WireFaceRef) -> String {
    let body = usize::try_from(r.body).ok().and_then(|i| labels.get(i)).map_or_else(|| format!("body #{}", r.body), Clone::clone);
    format!("{body} :: {}", r.face)
}

/// The faces of an item for display: references when it has them, else names.
fn faces_text(names: &[String], refs: &[WireFaceRef], labels: &[String]) -> String {
    if refs.is_empty() { names.join(", ") } else { refs.iter().map(|r| ref_label(labels, r)).collect::<Vec<_>>().join(", ") }
}

/// The labels of a study's bodies, in order.
fn body_labels(study: &FeaStudy) -> Vec<String> {
    (0..study.bodies.len()).map(|i| study_body_label(study, i)).collect()
}

/// The picks `study` can bind from the faces picked in the 3D view. `body` is a single-body
/// study's body under its current world name (the placement it is bound to).
#[must_use]
pub fn study_picks(study: &FeaStudy, body: &str, picked: &[PickedFace]) -> Picks {
    if !study.is_multibody() {
        return Picks { names: picked_on(picked, body), refs: Vec::new(), labels: Vec::new() };
    }
    let mut picks = Picks { labels: body_labels(study), ..Picks::default() };
    for face in picked {
        let Some(key) = &face.body_key else { continue };
        let Some(index) = study.bodies.iter().position(|b| b.key == *key).and_then(|i| u32::try_from(i).ok()) else { continue };
        picks.names.push(face.face_name.clone());
        picks.refs.push(WireFaceRef { body: index, face: face.face_name.clone() });
    }
    picks
}

/// A row with a description, an edit button and a remove button; reports what was clicked.
fn item_row(ui: &mut egui::Ui, desc: String, editing: bool) -> (bool, bool, bool) {
    let t = Tokens::get();
    let (mut edit, mut remove) = (false, false);
    let row = ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("×").backing_on_hover_text("Remove").clicked() {
                remove = true;
            }
            if ui.add(egui::Button::selectable(editing, "Edit").small()).backing_on_hover_text("Edit in place").clicked() {
                edit = true;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(desc).size(t.font_small).color(t.text)).truncate());
            });
        });
    });
    (edit, remove, row.response.contains_pointer())
}

/// The inline editor's frame: the item's name, its fields, its faces with "Use picked faces",
/// then Save and Cancel. Returns `Some(true)` on Save, `Some(false)` on Cancel.
fn edit_frame(ui: &mut egui::Ui, name: &mut String, faces: Option<FacesMut<'_>>, picks: &Picks, fields: impl FnOnce(&mut egui::Ui)) -> Option<bool> {
    let t = Tokens::get();
    let mut outcome = None;
    egui::Frame::new().fill(t.panel_header).stroke(Stroke::new(1.0, t.accent)).corner_radius(t.radius_sm).inner_margin(t.space_6).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Name:").size(t.font_small).color(t.text_dim));
            ui.add(egui::TextEdit::singleline(name).desired_width(140.0));
        });
        fields(ui);
        if let Some((names, refs)) = faces {
            let text = faces_text(names, refs, &picks.labels);
            ui.add(egui::Label::new(RichText::new(format!("Faces: {text}")).size(t.font_small).color(t.text_dim)).wrap());
            let label = format!("Use picked faces ({})", picks.len());
            if ui
                .add_enabled(!picks.is_empty(), egui::Button::new(label).small())
                .backing_on_hover_text("Rebind to the faces picked in the 3D view")
                .clicked()
            {
                picks.apply(names, refs);
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                outcome = Some(true);
            }
            if ui.button("Cancel").clicked() {
                outcome = Some(false);
            }
        });
    });
    outcome
}

/// A unique "Kind N" name not yet used in `taken`.
fn next_name(kind: &str, taken: &[&str]) -> String {
    let base = kind.split(['/', '(']).next().unwrap_or(kind).trim();
    (1..).map(|n| format!("{base} {n}")).find(|cand| !taken.contains(&cand.as_str())).unwrap_or_else(|| base.to_owned())
}

/// The material section: follow the CAD body's material, or pick an override preset.
fn show_material_section(st: &mut State, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.label(RichText::new("Material").strong().size(t.font_small).color(t.text_dim));
    let mut use_cad = study.use_cad_material;
    if ui.checkbox(&mut use_cad, "Use CAD material").backing_on_hover_text("Solve with the material assigned to the body in the design").changed() {
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "use_cad_material": use_cad})));
    }
    let describe = |m: &WireMaterial| {
        format!(
            "{}  (E={:.1} GPa, ν={:.2}{})",
            m.name,
            m.young_pa * 1e-9,
            m.poisson,
            m.yield_pa.map(|y| format!(", σy={:.0} MPa", y * 1e-6)).unwrap_or_default()
        )
    };
    if use_cad {
        // The placement the study is bound to, not whichever body now has its name.
        let world = crate::single_body_world(session, study).unwrap_or_default();
        let info = fx_engine_fea::cad_material::cad_material_info_world(&session.doc, &session.model.state(), &world);
        let text = match (&info.assigned, &info.material) {
            (_, Some(m)) => format!("CAD: {}", describe(m)),
            (Some(name), None) => format!("CAD: {name} has no elastic data (using {})", study.material.name),
            (None, None) => format!("CAD: none assigned (using {})", study.material.name),
        };
        let colour = if info.material.is_some() { t.text } else { t.warning };
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(colour)).wrap());
        if shows_material_properties(study) {
            let m = info.material.as_ref().unwrap_or(&study.material);
            show_thermal_material(ui, study, m);
        }
        if takes_plasticity(&study.analysis) {
            hint(ui, "Plasticity: untick Use CAD material to set a hardening modulus (the CAD material solves elastic).");
        }
    } else {
        ui.label(RichText::new(describe(&study.material)).size(t.font_small).color(t.text));
        ui.horizontal_wrapped(|ui| {
            for (idx, preset) in MATERIAL_PRESETS.iter().enumerate() {
                if ui.selectable_label(study.material.name == preset.label, preset.short).clicked() {
                    st.draft_material_idx = idx;
                    actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "material": preset_material(idx)})));
                }
            }
        });
        if shows_material_properties(study) {
            edit_thermal_material(&mut st.drag_drafts, study, ui, actions);
        }
        if takes_plasticity(&study.analysis) {
            edit_plasticity(&mut st.drag_drafts, study, ui, actions);
        }
    }
}

/// Whether `analysis` solves a bilinear plastic material when it has a hardening modulus: a
/// nonlinear static study or a drop test (the worker warns a drop test whose elastic peak passes
/// yield to add one, so the control must be reachable there too).
#[must_use]
pub fn takes_plasticity(analysis: &fx_fea_types::WireAnalysisType) -> bool {
    analysis.is_nonlinear() || analysis.is_drop_test()
}

/// Default hardening modulus when plasticity is switched on: this fraction of Young's modulus.
pub const DEFAULT_HARDENING_FRACTION: f64 = 0.01;

/// The override material with plasticity on (`H` = [`DEFAULT_HARDENING_FRACTION`] of `E`) or
/// off. `None` when plasticity cannot start (no yield strength) or nothing changes.
#[must_use]
pub fn with_plasticity(m: &WireMaterial, on: bool) -> Option<WireMaterial> {
    if on == m.hardening_modulus_pa.is_some() || (on && !m.yield_pa.is_some_and(|y| y.is_finite() && y > 0.0)) {
        return None;
    }
    let mut next = m.clone();
    next.hardening_modulus_pa = on.then_some(DEFAULT_HARDENING_FRACTION * m.young_pa).filter(|h| h.is_finite());
    Some(next)
}

/// The override material's plasticity for a nonlinear study or drop test: a toggle, then the hardening
/// modulus `H` in GPa (0 = perfectly plastic) once yielding starts at `σy`.
fn edit_plasticity(drafts: &mut DragDrafts, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let m = &study.material;
    let has_yield = m.yield_pa.is_some_and(|y| y.is_finite() && y > 0.0);
    let mut next: Option<WireMaterial> = None;
    ui.push_id(("fx_fea_plasticity", &study.id), |ui| {
        ui.horizontal(|ui| {
            let mut on = m.hardening_modulus_pa.is_some();
            let resp = ui
                .add_enabled(has_yield, egui::Checkbox::new(&mut on, "Plasticity"))
                .backing_on_hover_text("Yield at the material's yield strength, then harden linearly with modulus H (bilinear, isotropic)");
            if resp.changed() {
                next = with_plasticity(m, on);
            }
            if let Some(h) = m.hardening_modulus_pa {
                ui.label(RichText::new("H:").size(t.font_small).color(t.text_dim))
                    .backing_on_hover_text("Hardening modulus: the stress-strain slope after yield (0 = perfectly plastic)");
                let top = if m.young_pa.is_finite() && m.young_pa > 0.0 { m.young_pa * 0.999e-9 } else { 1e3 };
                let saved_gpa = if h.is_finite() { h * 1e-9 } else { 0.0 };
                if let Some(gpa) = deferred_number_edit(drafts, &study.id, "plasticity:H", saved_gpa, ui, |ui, v| {
                    let field = unit_number(v, 0.01).range(0.0..=top).max_decimals(3).suffix(" GPa");
                    unit_drag_value(ui, field, Some(FeaUnit::ModulusGPa), None)
                }) && gpa * 1e9 != h
                {
                    let mut m2 = m.clone();
                    m2.hardening_modulus_pa = Some((gpa * 1e9).max(0.0));
                    next = Some(m2);
                }
            }
        });
    });
    if !has_yield {
        hint(ui, "Plasticity needs a yield strength in the material.");
    }
    if let Some(m) = next {
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "material": m})));
    }
}

/// Whether the material section lists the material's physical properties for `study`: a thermal
/// or heated airflow study (conductivity and expansion), or any study needing a property the
/// presets' elastic summary does not show (density, specific heat).
fn shows_material_properties(study: &FeaStudy) -> bool {
    study.analysis.uses_thermal() || study.analysis.is_cfd_thermal() || crate::reads_density(study) || crate::needs_specific_heat(study)
}

/// `k` in W/(m·K) and `α` in µm/(m·K) (µ/K) for display, plus the specific heat `c` in
/// J/(kg·K) with `with_specific_heat` (a study that stores heat); `—` when unset.
#[must_use]
pub fn thermal_material_text(m: &WireMaterial, with_specific_heat: bool) -> String {
    let k = m.conductivity_w_m_k.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_num);
    let a = m.thermal_expansion_1_k.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), |v| fmt_num(v * 1e6));
    if with_specific_heat {
        let c = m.specific_heat_j_kg_k.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_num);
        format!("k = {k} W/(m·K), α = {a} µ/K, c = {c} J/(kg·K)")
    } else {
        format!("k = {k} W/(m·K), α = {a} µ/K")
    }
}

/// The material's mass density `ρ` in kg/m³ for display; `—` when unset.
#[must_use]
pub fn density_text(m: &WireMaterial) -> String {
    let rho = m.density_kg_m3.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_num);
    format!("ρ = {rho} kg/m³")
}

/// The CAD material's properties that `study` reads (read only), in the warning colour when it
/// lacks one ([`crate::material_gap_of`]).
fn show_thermal_material(ui: &mut egui::Ui, study: &FeaStudy, m: &WireMaterial) {
    let t = Tokens::get();
    let colour = if crate::material_gap_of(study, m).is_some() { t.warning } else { t.text };
    if study.analysis.uses_thermal() || study.analysis.is_cfd_thermal() {
        ui.label(RichText::new(thermal_material_text(m, crate::needs_specific_heat(study))).size(t.font_small).color(colour));
    } else if crate::needs_specific_heat(study) {
        let c = m.specific_heat_j_kg_k.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_num);
        ui.label(RichText::new(format!("c = {c} J/(kg·K)")).size(t.font_small).color(colour));
    }
    if crate::reads_density(study) {
        ui.label(RichText::new(density_text(m)).size(t.font_small).color(colour));
    }
}

/// The override material's properties `study` needs, editable: thermal conductivity and expansion
/// for a thermal or heated airflow study, the mass density when the analysis needs mass, and the
/// specific heat when it stores heat (transient thermal, airflow heating the solid).
fn edit_thermal_material(drafts: &mut DragDrafts, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let m = &study.material;
    let thermal = study.analysis.uses_thermal() || study.analysis.is_cfd_thermal();
    let stores_heat = crate::needs_specific_heat(study);
    let needs_density = crate::reads_density(study);
    let mut next = m.clone();
    let mut changed = false;
    ui.push_id(("fx_fea_thermal_material", &study.id), |ui| {
        if thermal {
            ui.horizontal(|ui| {
                ui.label(RichText::new("k:").size(t.font_small).color(t.text_dim));
                let saved_k = m.conductivity_w_m_k.filter(|v| v.is_finite()).unwrap_or(0.0);
                if let Some(k) = deferred_number_edit(drafts, &study.id, "mat:k", saved_k, ui, |ui, v| {
                    let field = unit_number(v, 0.5).range(0.0..=1e6).suffix(" W/(m·K)");
                    unit_drag_value(ui, field, Some(FeaUnit::ConductivityWmK), None)
                }) && Some(k) != m.conductivity_w_m_k
                {
                    next.conductivity_w_m_k = (k > 0.0).then_some(k);
                    changed = true;
                }
                ui.label(RichText::new("α:").size(t.font_small).color(t.text_dim));
                let saved_a = m.thermal_expansion_1_k.filter(|v| v.is_finite()).map_or(0.0, |v| v * 1e6);
                if let Some(a) = deferred_number_edit(drafts, &study.id, "mat:alpha", saved_a, ui, |ui, v| {
                    ui.add(egui::DragValue::new(v).speed(0.1).range(-1e4..=1e4).suffix(" µ/K"))
                }) && Some(a * 1e-6) != m.thermal_expansion_1_k
                {
                    next.thermal_expansion_1_k = Some(a * 1e-6);
                    changed = true;
                }
            });
        }
        if needs_density || stores_heat {
            ui.horizontal(|ui| {
                if needs_density {
                    ui.label(RichText::new("ρ:").size(t.font_small).color(t.text_dim))
                        .backing_on_hover_text("Mass density: the mass per cubic metre");
                    let saved_rho = m.density_kg_m3.filter(|v| v.is_finite()).unwrap_or(0.0);
                    if let Some(rho) = deferred_number_edit(drafts, &study.id, "mat:rho", saved_rho, ui, |ui, v| {
                        let field = unit_number(v, 10.0).range(0.0..=MAX_PANEL_DENSITY_KG_M3).suffix(" kg/m³");
                        unit_drag_value(ui, field, Some(FeaUnit::DensityKgM3), None)
                    }) && Some(rho) != m.density_kg_m3
                    {
                        next.density_kg_m3 = (rho > 0.0).then_some(rho);
                        changed = true;
                    }
                }
                if stores_heat {
                    ui.label(RichText::new("c_p:").size(t.font_small).color(t.text_dim))
                        .backing_on_hover_text("Specific heat capacity: the heat stored per kilogram per kelvin");
                    let saved_c = m.specific_heat_j_kg_k.filter(|v| v.is_finite()).unwrap_or(0.0);
                    let top = fx_engine_fea::MAX_SPECIFIC_HEAT_J_KG_K;
                    if let Some(c) = deferred_number_edit(drafts, &study.id, "mat:cp", saved_c, ui, |ui, v| {
                        let field = unit_number(v, 5.0).range(0.0..=top).suffix(" J/(kg·K)");
                        unit_drag_value(ui, field, Some(FeaUnit::SpecificHeat), None)
                    }) && Some(c) != m.specific_heat_j_kg_k
                    {
                        next.specific_heat_j_kg_k = fx_engine_fea::usable_specific_heat(c);
                        changed = true;
                    }
                }
            });
        }
    });
    if changed {
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "material": next})));
    }
    if let Some(gap) = crate::material_gap_of(study, m) {
        ui.label(RichText::new(material_gap_prompt(gap)).size(t.font_small).color(t.warning));
    }
}

/// The densest material the panel's density field accepts (kg/m³): what `sim.study.update` accepts.
const MAX_PANEL_DENSITY_KG_M3: f64 = 1e6;

/// The material section's prompt for the property the study still lacks.
#[must_use]
pub fn material_gap_prompt(gap: crate::MaterialGap) -> &'static str {
    match gap {
        crate::MaterialGap::Density => "Set a mass density: this study needs the part's mass.",
        crate::MaterialGap::Conductivity => "Set a thermal conductivity to solve heat flow.",
        crate::MaterialGap::SpecificHeat => "Set a specific heat to solve heat flow over time or heat the part in the airflow.",
        crate::MaterialGap::Expansion => "Set a thermal expansion coefficient: it is this study's load.",
    }
}

/// The mesh section: global size, through-thickness layers and local face refinements.
fn show_mesh_section(st: &mut State, owner: DraftOwner, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.label(RichText::new("Mesh (Tet10)").strong().size(t.font_small).color(t.text_dim));
    let saved_mm = study.mesh.target_size_m.map_or(0.0, |m| m * 1000.0);
    let slider_opts = Slider { format: format_mm, ..Default::default() };
    if let Some(mesh_mm) = deferred_number_edit(&mut st.drag_drafts, &study.id, "mesh:global_size_mm", saved_mm, ui, |ui, v| {
        solidcraft_ui_kit::slider(ui, v, 0.0..=25.0, slider_opts)
    }) {
        let mut next_mesh = study.mesh.clone();
        next_mesh.target_size_m = (mesh_mm > 0.05).then_some(mesh_mm * 1e-3);
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
    }

    ui.horizontal(|ui| {
        ui.label(RichText::new("Through-thickness layers:").size(t.font_small).color(t.text_dim));
        let current = study.mesh.layers_through_thickness.unwrap_or(DEFAULT_LAYERS);
        let mut idx = (current.round().clamp(1.0, 4.0) as usize).saturating_sub(1);
        let segments = solidcraft_ui_kit::Segments { small: true, compact: true, ..Default::default() };
        if solidcraft_ui_kit::segmented(ui, &mut idx, &LAYER_CHOICES, segments) {
            let mut next_mesh = study.mesh.clone();
            next_mesh.layers_through_thickness = Some((idx + 1) as f64);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
        }
    });

    // Local refinements: listed with in-place edit and remove, then the "+ Refine Face" row.
    let mut remove: Option<usize> = None;
    for (i, local) in study.mesh.local_sizes.iter().enumerate() {
        let editing_this =
            st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::LocalSize(_)));
        let desc = format!(
            "Refine `{}` {} mm: {}",
            local.name,
            fmt_num(local.target_size_m * 1e3),
            faces_text(&local.face_names, &local.face_refs, &picks.labels)
        );
        let (edit, rm, _) = item_row(ui, desc, editing_this);
        if rm {
            remove = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit::new(owner, &study.id, i, SetupEditItem::LocalSize(local.clone())));
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::LocalSize(work), .. }) = st.editing.as_mut() {
            let mut size = work.target_size_m;
            let outcome = edit_frame(ui, &mut work.name, Some((&mut work.face_names, &mut work.face_refs)), picks, |ui| {
                scalar_editor(ui, "Size (mm):", &mut size, 1e3, 0.05, FeaUnit::Mm);
            });
            work.target_size_m = size;
            match outcome {
                Some(true) => {
                    let saved = work.clone();
                    let mut next_mesh = study.mesh.clone();
                    if draft_still_fits(st, owner, study)
                        && let Some(slot) = next_mesh.local_sizes.get_mut(i)
                    {
                        *slot = saved;
                        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
                    }
                    st.editing = None;
                }
                Some(false) => st.editing = None,
                None => {}
            }
        }
    }
    if let Some(idx) = remove {
        let mut next_mesh = study.mesh.clone();
        if idx < next_mesh.local_sizes.len() {
            next_mesh.local_sizes.remove(idx);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
            st.editing = None;
        }
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Local size (mm):").size(t.font_small).color(t.text_dim));
        let field = unit_number(&mut st.draft_local_size_mm, 0.05).range(0.01..=1000.0);
        unit_drag_value(ui, field, Some(FeaUnit::Mm), None);
        if ui
            .add_enabled(!picks.is_empty(), egui::Button::new("+ Refine Face"))
            .backing_on_hover_text("Mesh the picked faces at this element size")
            .clicked()
        {
            let taken: Vec<&str> = study.mesh.local_sizes.iter().map(|l| l.name.as_str()).collect();
            let mut next_mesh = study.mesh.clone();
            next_mesh.local_sizes.push(WireLocalMeshSize {
                name: next_name("Refine", &taken),
                face_names: picks.names.clone(),
                face_refs: picks.refs.clone(),
                target_size_m: st.draft_local_size_mm * 1e-3,
            });
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
        }
    });
}

/// Save's check of the open draft against `study` in the design `owner` ([`SetupEdit::check`]):
/// `true` when it may be written, else `false` with the setup notice saying why it was not.
fn draft_still_fits(st: &mut State, owner: DraftOwner, study: &FeaStudy) -> bool {
    let Some(edit) = st.editing.as_mut() else { return false };
    match edit.check(owner, study) {
        Ok(()) => true,
        Err(why) => {
            st.setup_notice = Some(SetupNotice { study_id: study.id.clone(), text: format!("Not saved: {why}. Edit it again.") });
            false
        }
    }
}

/// The setup notice of `study`, if there is one, with `×` to dismiss it.
fn show_setup_notice(st: &mut State, study: &FeaStudy, ui: &mut egui::Ui) {
    let Some(notice) = st.setup_notice.as_ref().filter(|n| n.study_id == study.id) else { return };
    let t = Tokens::get();
    let mut dismiss = false;
    ui.horizontal(|ui| {
        if ui.small_button("×").backing_on_hover_text("Dismiss this note").clicked() {
            dismiss = true;
        }
        ui.add(egui::Label::new(RichText::new(&notice.text).size(t.font_small).color(t.warning)).wrap());
    });
    if dismiss {
        st.setup_notice = None;
    }
}

fn show_study_editor(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    picked: &[PickedFace],
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    let owner = DraftOwner::of(session);
    // A draft of another study is dropped; one of another design, or of a row that is gone or
    // changed under it (an undo), is dropped with a note.
    if let Some(edit) = st.editing.as_mut() {
        if edit.study_id != study.id {
            st.editing = None;
        } else if let Err(why) = edit.check(owner, study) {
            st.setup_notice = Some(SetupNotice { study_id: study.id.clone(), text: format!("Your edit was discarded: {why}.") });
            st.editing = None;
        }
    }
    show_setup_notice(st, study, ui);
    // A single-body study binds faces on the placement it is bound to, whatever its name now
    // (none when that placement is gone).
    let body_name = if study.is_multibody() {
        study.body.clone()
    } else {
        fx_engine_fea::assembly::single_body_world_name(&session.doc, &session.model.state(), study).unwrap_or_default()
    };
    let picks = study_picks(study, &body_name, picked);
    let live = fx_engine_fea::assembly::list_live_bodies(&session.doc, &session.model.state());
    ui.separator();
    show_analysis_section(&mut st.drag_drafts, session, study, &picks, ui, actions);
    if live.len() >= 2 || study.is_multibody() {
        ui.add_space(t.space_4);
        show_bodies_section(st, session, study, &live, ui, actions);
    }
    ui.add_space(t.space_4);
    show_material_section(st, session, study, ui, actions);
    ui.add_space(t.space_4);
    show_mesh_section(st, owner, study, &picks, ui, actions);
    if offers_shell(study) {
        ui.add_space(t.space_4);
        show_shell_section(&mut st.drag_drafts, study, &picks, ui, actions);
    }
    if fx_engine_fea::supports_fatigue(&study.analysis) {
        ui.add_space(t.space_4);
        let materials = crate::solve_materials(session, study);
        show_fatigue_section(&mut st.drag_drafts, &mut st.fatigue_drafts, study, &materials, ui, actions);
    }
    if study.bodies.len() >= 2 {
        ui.add_space(t.space_4);
        show_ties_section(st, session, study, &picks, ui, actions);
        if study.analysis.is_nonlinear() || !study.contacts.is_empty() {
            ui.add_space(t.space_4);
            show_contacts_section(st, session, study, &picks, ui, actions);
        }
        show_pair_suggestions(st, study, ui, actions);
    }

    // Shared face picker status
    let structural = study.analysis.uses_structural();
    let thermal = study.analysis.uses_thermal();
    ui.add_space(t.space_4);
    ui.separator();
    ui.horizontal(|ui| {
        let title = if structural || study.analysis.is_cfd() { "Supports & Loads" } else { "Thermal BCs & Loads" };
        ui.label(RichText::new(title).strong().size(t.font_small).color(t.text_dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.checkbox(&mut st.show_glyphs, "Show").backing_on_hover_text("Show supports and loads in the 3D view").changed() {
                st.bump_revision();
            }
        });
    });
    if study.analysis.is_cfd() {
        hint(ui, "Not used: a CFD study needs no supports or loads (the inlet, the outlet and the heat power are its boundary conditions).");
        let kept = study.constraints.len() + study.loads.len();
        if kept > 0 {
            hint(ui, &format!("{kept} support(s) or load(s) are kept but not used by the airflow."));
        }
        return;
    }
    if picks.is_empty() {
        let on = match (study.is_multibody(), body_name.is_empty()) {
            (true, _) => "the study's bodies".to_owned(),
            (false, true) => format!("`{}`", study.body),
            (false, false) => format!("`{body_name}`"),
        };
        let what = if structural { "supports or loads" } else { "temperatures, heat flux or convection" };
        hint(ui, &format!("Pick face(s) on {on} in the 3D view to bind {what}."));
    } else if study.is_multibody() {
        let summary: Vec<String> = picks.refs.iter().map(|r| ref_label(&picks.labels, r)).collect();
        ui.add(egui::Label::new(RichText::new(format!("Picked: {}", summary.join(", "))).size(t.font_small).color(t.accent)).wrap());
    } else {
        let summary: Vec<String> = picked
            .iter()
            .filter(|f| f.body == body_name)
            .map(|f| if f.inferred { format!("{} (inferred)", f.face_name) } else { f.face_name.clone() })
            .collect();
        ui.add(egui::Label::new(RichText::new(format!("Picked: {}", summary.join(", "))).size(t.font_small).color(t.accent)).wrap());
    }

    if structural {
        show_constraints(st, owner, study, &picks, ui, actions);
        ui.add_space(t.space_4);
        if study.analysis.is_modal() {
            hint(ui, "Loads: not used. A modal study finds free vibration, which loads do not change.");
        } else {
            if study.analysis.is_buckle() {
                hint(ui, "Loads are the buckling preload: each load factor (λ) multiplies them.");
            }
            if study.analysis.is_thermal_stress() {
                hint(ui, "The thermal expansion loads the part; add supports, and any mechanical loads on top.");
            }
            show_loads(st, owner, study, &picks, ui, actions);
        }
    } else {
        let ignored = study.constraints.iter().filter(|c| !c.is_thermal()).count() + study.loads.iter().filter(|l| !l.is_thermal()).count();
        if ignored > 0 {
            hint(ui, &format!("{ignored} support(s) or load(s) are kept but not used: a thermal study solves heat flow only."));
        }
    }
    if thermal {
        if structural {
            ui.add_space(t.space_4);
            ui.label(RichText::new("Thermal BCs & Loads").strong().size(t.font_small).color(t.text_dim));
        }
        show_thermal_section(st, owner, study, &picks, ui, actions);
    } else {
        let ignored = study.constraints.iter().filter(|c| c.is_thermal()).count() + study.loads.iter().filter(|l| l.is_thermal()).count();
        if ignored > 0 {
            hint(ui, &format!("{ignored} thermal item(s) are kept but not used: switch to Thermal or Th.Stress to solve them."));
        }
    }
}

/// The thermal conditions and loads: fixed temperatures (stored with the supports), heat flux,
/// convection and heat generation (stored with the loads), each edited in place, then the
/// `+ Temperature`, `+ Heat Flux`, `+ Convection` and `+ Heat Gen` buttons.
fn show_thermal_section(st: &mut State, owner: DraftOwner, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let mut remove_bc: Option<usize> = None;
    for (i, c) in study.constraints.iter().enumerate().filter(|(_, c)| c.is_thermal()) {
        let editing_this =
            st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::Constraint(_)));
        let (edit, rm, hovered) = ui.push_id(("fx_fea_thermal_bc", i), |ui| item_row(ui, describe_constraint(c), editing_this)).inner;
        if hovered {
            st.hovered_bc_idx = Some(i);
        }
        if rm {
            remove_bc = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit::new(owner, &study.id, i, SetupEditItem::Constraint(c.clone())));
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::Constraint(work), .. }) = st.editing.as_mut() {
            let mut params = work.clone();
            let (name, faces) = constraint_parts_mut(work);
            let outcome = edit_frame(ui, name, Some((&mut *faces.0, &mut *faces.1)), picks, |ui| constraint_params(ui, &mut params));
            let (name, names, refs) = (name.clone(), faces.0.clone(), faces.1.clone());
            *work = params;
            let (n, (f, r)) = constraint_parts_mut(work);
            (*n, *f, *r) = (name, names, refs);
            match outcome {
                Some(true) => {
                    let saved = work.clone();
                    let mut next = study.constraints.clone();
                    if draft_still_fits(st, owner, study)
                        && let Some(slot) = next.get_mut(i)
                    {
                        *slot = saved;
                        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
                    }
                    st.editing = None;
                }
                Some(false) => st.editing = None,
                None => {}
            }
        }
    }
    let mut remove_load: Option<usize> = None;
    for (i, load) in study.loads.iter().enumerate().filter(|(_, l)| l.is_thermal()) {
        let editing_this = st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::Load(_)));
        let desc = describe_load_in(load, &picks.labels);
        let (edit, rm, hovered) = ui.push_id(("fx_fea_thermal_load", i), |ui| item_row(ui, desc, editing_this)).inner;
        if hovered {
            st.hovered_load_idx = Some(i);
        }
        if rm {
            remove_load = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit::new(owner, &study.id, i, SetupEditItem::Load(load.clone())));
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::Load(work), .. }) = st.editing.as_mut() {
            let mut params = work.clone();
            let (name, faces) = load_parts_mut(work);
            let labels = &picks.labels;
            let outcome = edit_frame(ui, name, faces, picks, |ui| {
                load_params(ui, &mut params);
                if let WireLoad::HeatGeneration { body, .. } = &mut params {
                    heat_body_selector(ui, body, labels);
                }
            });
            let (name, faces) = {
                let (n, f) = load_parts_mut(work);
                (n.clone(), f.map(|(names, refs)| (names.clone(), refs.clone())))
            };
            *work = params;
            let (n, f) = load_parts_mut(work);
            *n = name;
            if let (Some((names_slot, refs_slot)), Some((names, refs))) = (f, faces) {
                (*names_slot, *refs_slot) = (names, refs);
            }
            match outcome {
                Some(true) => {
                    let saved = work.clone();
                    let mut next = study.loads.clone();
                    if draft_still_fits(st, owner, study)
                        && let Some(slot) = next.get_mut(i)
                    {
                        *slot = saved;
                        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
                    }
                    st.editing = None;
                }
                Some(false) => st.editing = None,
                None => {}
            }
        }
    }
    if let Some(idx) = remove_bc {
        let mut next = study.constraints.clone();
        if idx < next.len() {
            next.remove(idx);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
            st.editing = None;
        }
    } else if let Some(idx) = remove_load {
        let mut next = study.loads.clone();
        if idx < next.len() {
            next.remove(idx);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
            st.editing = None;
        }
    }

    ui.horizontal_wrapped(|ui| {
        for (kind, label) in THERMAL_KINDS.iter().enumerate() {
            let item = thermal_template(kind);
            let needs_faces = !matches!(item, ThermalItem::Load(WireLoad::HeatGeneration { .. }));
            let tip =
                if needs_faces { "Add on the picked faces, then edit its value" } else { "Heat the whole study (or one body), then edit its value" };
            let button = egui::Button::new(format!("+ {label}")).small();
            if ui.add_enabled(!needs_faces || !picks.is_empty(), button).backing_on_hover_text(tip).clicked()
                && let Some(action) = add_thermal_item(study, picks, item, label)
            {
                actions.push(action);
            }
        }
    });
    if !crate::has_heat_sink(study) {
        hint(ui, "Add a Temperature or a Convection so the heat has somewhere to go.");
    }
}

/// The `sim.study.update` that adds `item` (named after `kind`, bound to `picks` when it takes
/// faces) to `study`.
#[must_use]
pub fn add_thermal_item(study: &FeaStudy, picks: &Picks, item: ThermalItem, kind: &str) -> Option<(String, Value)> {
    match item {
        ThermalItem::Constraint(mut c) => {
            let taken: Vec<&str> = study.constraints.iter().map(WireConstraint::name).collect();
            let (name, (names, refs)) = constraint_parts_mut(&mut c);
            *name = next_name(kind, &taken);
            picks.apply(names, refs);
            if names.is_empty() {
                return None;
            }
            let mut next = study.constraints.clone();
            next.push(c);
            Some(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})))
        }
        ThermalItem::Load(mut l) => {
            let taken: Vec<&str> = study.loads.iter().map(WireLoad::name).collect();
            let (name, faces) = load_parts_mut(&mut l);
            *name = next_name(kind, &taken);
            if let Some((names, refs)) = faces {
                picks.apply(names, refs);
                if names.is_empty() {
                    return None;
                }
            }
            let mut next = study.loads.clone();
            next.push(l);
            Some(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})))
        }
    }
}

fn safety_label(status: SafetyStatus) -> &'static str {
    match status {
        SafetyStatus::Diagnostic => "Diagnostic",
        SafetyStatus::NoContact => "No floor contact",
        SafetyStatus::Unavailable => "Safety factor unavailable",
        SafetyStatus::Converged => "Numerically converged",
        SafetyStatus::Unresolved => "Unresolved",
        SafetyStatus::Singular => "Probable singularity",
    }
}

fn show_safety_assessment(ui: &mut egui::Ui, assessment: &SafetyAssessment, impact: bool) {
    let t = Tokens::get();
    let color = if assessment.status == SafetyStatus::Converged { t.text } else { t.warning };
    ui.label(RichText::new(safety_label(assessment.status)).strong().size(t.font_small).color(color));
    ui.add(egui::Label::new(RichText::new(&assessment.reason).size(t.font_small).color(color)).wrap());
    // Event-wide diagnostic only. A stored frame or a body peak cannot establish a margin.
    if impact
        && matches!(assessment.status, SafetyStatus::Diagnostic | SafetyStatus::Unresolved | SafetyStatus::Converged)
        && let Some(sf) = assessment.diagnostic_safety_factor.filter(|v| v.is_finite() && *v > 0.0)
    {
        let text = format!("Diagnostic SF {sf:.3}");
        ui.label(RichText::new(text).size(t.font_small).color(t.warning));
    }
}

/// The per-body results table of a multi-body solve (nothing for one body).
fn show_body_results(ui: &mut egui::Ui, sum: &fx_fea_types::WireResultSummary, value_color: Color32, allow_sf: bool) {
    if sum.body_summaries.is_empty() {
        return;
    }
    let t = Tokens::get();
    // A thermal solve lists body temperatures; a pure thermal one has no stress columns.
    let temperatures = sum.thermal.is_some() || sum.body_summaries.iter().any(|b| b.max_temperature_c.is_some());
    let structural = sum.thermal.as_ref().is_none_or(|th| th.reference_temp_c.is_some()) || sum.max_von_mises_pa > 0.0;
    let mut heads: Vec<&str> = vec!["Body"];
    if structural {
        heads.extend(["Peak σ (MPa)", "|u| (mm)"]);
        if allow_sf {
            heads.push("SF");
        }
    }
    if temperatures {
        heads.extend(["Min T (°C)", "Max T (°C)"]);
    }
    let temp = |v: Option<f64>| v.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), |v| format!("{v:.1}"));
    ui.add_space(t.space_4);
    egui::Grid::new("fx_fea_body_table").num_columns(heads.len()).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        for head in &heads {
            ui.label(RichText::new(*head).size(t.font_small).strong().color(t.text_dim));
        }
        ui.end_row();
        for body in &sum.body_summaries {
            ui.add(egui::Label::new(RichText::new(&body.id).size(t.font_small).color(t.text)).truncate());
            if structural {
                ui.label(RichText::new(format!("{:.3}", body.max_von_mises_pa * 1e-6)).size(t.font_small).color(value_color));
                ui.label(RichText::new(format!("{:.5}", body.max_displacement_m * 1e3)).size(t.font_small).color(value_color));
                if allow_sf {
                    let sf = body.min_safety_factor.filter(|v| v.is_finite() && *v > 0.0).map_or_else(|| "—".to_owned(), |v| format!("{v:.2}"));
                    ui.label(RichText::new(sf).size(t.font_small).color(value_color));
                }
            }
            if temperatures {
                ui.label(RichText::new(temp(body.min_temperature_c)).size(t.font_small).color(value_color));
                ui.label(RichText::new(temp(body.max_temperature_c)).size(t.font_small).color(value_color));
            }
            ui.end_row();
        }
    });
}

/// A new study body for the live body `entry`.
fn study_body_for(entry: &LiveBodyEntry, use_cad_material: bool) -> FeaStudyBody {
    FeaStudyBody { key: entry.key.clone(), label: entry.world_name.clone(), use_cad_material, material: None, mesh: None, shell: None }
}

/// `study` with the live body `entry` added. A single-body study first takes its own body
/// (`primary`, the placement it is bound to) as body 0 (its supports and loads are bound there).
#[must_use]
pub fn with_body_added(study: &FeaStudy, primary: Option<&LiveBodyEntry>, entry: &LiveBodyEntry) -> FeaStudy {
    let mut next = study.clone();
    if next.bodies.is_empty()
        && let Some(primary) = primary
    {
        next.bodies.push(study_body_for(primary, study.use_cad_material));
    }
    if !next.bodies.iter().any(|b| b.key == entry.key) {
        next.bodies.push(study_body_for(entry, study.use_cad_material));
    }
    next
}

pub use fx_engine_fea::assembly::{BodyRemoval, without_body, without_body_report};

/// A `sim.study.update` replacing a study's bodies and everything bound to them.
fn bodies_update(next: &FeaStudy) -> (String, Value) {
    (
        "sim.study.update".to_owned(),
        json!({
            "id": next.id,
            "body": next.body,
            "bodies": next.bodies,
            "ties": next.ties,
            "contacts": next.contacts,
            "constraints": next.constraints,
            "loads": next.loads,
            "mesh": next.mesh,
            "analysis": next.analysis,
        }),
    )
}

/// The Bodies section: which live bodies the study analyses (kept by stable instance key) and
/// each one's material.
fn show_bodies_section(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    live: &[LiveBodyEntry],
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    // What a removal took with it, for the setup notice.
    let mut removed: Option<String> = None;
    ui.label(RichText::new("Bodies").strong().size(t.font_small).color(t.text_dim));
    hint(ui, "Tick the bodies to analyse together. Each part instance is kept by its placement, so renaming or reordering parts keeps it.");
    let primary_entry = if study.is_multibody() { None } else { fx_engine_fea::assembly::single_body_entry(&session.doc, live, study) };
    for entry in live {
        let index = study.bodies.iter().position(|b| b.key == entry.key);
        let primary = primary_entry.is_some_and(|p| p.key == entry.key);
        let mut included = index.is_some() || primary;
        let last = primary || (study.bodies.len() == 1 && index.is_some());
        ui.push_id(("fx_fea_body", &entry.key.definition, &entry.key.occurrence_path), |ui| {
            ui.horizontal_wrapped(|ui| {
                let resp = ui
                    .add_enabled(!last, egui::Checkbox::new(&mut included, RichText::new(&entry.world_name).size(t.font_small)))
                    .backing_on_hover_text(if last { "A study needs at least one body" } else { "Analyse this body in the study" });
                if resp.changed() {
                    let next = match (included, index) {
                        (true, None) => Some(with_body_added(study, primary_entry, entry)),
                        (false, Some(i)) => {
                            let removal = without_body_report(study, i);
                            removed = removal.notice(&study_body_label(study, i));
                            Some(removal.study)
                        }
                        _ => None,
                    };
                    if let Some(next) = next {
                        actions.push(bodies_update(&next));
                    }
                }
                let (Some(i), Some(body)) = (index, index.and_then(|i| study.bodies.get(i))) else { return };
                let mut use_cad = body.use_cad_material;
                if ui.checkbox(&mut use_cad, RichText::new("CAD").size(t.font_small)).backing_on_hover_text("Use this body's CAD material").changed()
                {
                    let mut next = study.bodies.clone();
                    if let Some(slot) = next.get_mut(i) {
                        slot.use_cad_material = use_cad;
                    }
                    actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "bodies": next})));
                }
                let cad = use_cad.then(|| fx_engine_fea::cad_material::cad_material_for_body(session, &entry.world_name)).flatten();
                let gap = crate::material_gap_of(study, &fx_engine_fea::body_solved_material(study, body, cad.clone()).0);
                if use_cad {
                    let (text, colour) = match cad {
                        Some(m) => (m.name, t.text_dim),
                        None => (format!("none ({})", body.material.as_ref().unwrap_or(&study.material).name), t.warning),
                    };
                    ui.label(RichText::new(text).size(t.font_small).color(colour));
                } else {
                    let current = body.material.as_ref().unwrap_or(&study.material);
                    for (idx, preset) in MATERIAL_PRESETS.iter().enumerate() {
                        if ui.selectable_label(current.name == preset.label, RichText::new(preset.short).size(t.font_small)).clicked() {
                            let mut next = study.bodies.clone();
                            if let Some(slot) = next.get_mut(i) {
                                slot.material = Some(preset_material(idx));
                            }
                            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "bodies": next})));
                        }
                    }
                }
                if let Some(gap) = gap {
                    let how = if use_cad { "untick CAD and pick a preset" } else { "pick a preset" };
                    let text = format!("Lacks {}: {how}", gap.property());
                    ui.label(RichText::new(text).size(t.font_small).color(t.warning));
                }
            });
        });
    }
    // Study bodies whose instance is gone: never re-bound by name, only removed.
    for (i, body) in study.bodies.iter().enumerate() {
        if live.iter().any(|e| e.key == body.key) {
            continue;
        }
        ui.horizontal(|ui| {
            let label = format!("{} (instance missing)", study_body_label(study, i));
            ui.label(RichText::new(label).size(t.font_small).color(t.form_error));
            if study.bodies.len() > 1 && ui.small_button("×").backing_on_hover_text("Remove the missing body from the study").clicked() {
                let removal = without_body_report(study, i);
                removed = removal.notice(&study_body_label(study, i));
                actions.push(bodies_update(&removal.study));
            }
        });
    }
    if let Some(text) = removed {
        st.setup_notice = Some(SetupNotice { study_id: study.id.clone(), text });
    }
}

/// Whether a suggestion is already a confirmed tie or contact pair of `study`.
fn suggestion_confirmed(study: &FeaStudy, s: &WireTieSuggestion) -> bool {
    let pairs = study.ties.iter().map(|t| (&t.main, &t.secondary)).chain(study.contacts.iter().map(|c| (&c.main, &c.secondary)));
    pairs.into_iter().any(|(main, secondary)| {
        let same = main.contains(&s.main) && secondary.contains(&s.secondary);
        let swapped = main.contains(&s.secondary) && secondary.contains(&s.main);
        same || swapped
    })
}

/// A contact pair from a suggestion (frictionless), named after the pairs `study` has.
#[must_use]
pub fn contact_from_suggestion(study: &FeaStudy, s: &WireTieSuggestion) -> WireContact {
    let taken: Vec<&str> = study.contacts.iter().map(|c| c.name.as_str()).collect();
    WireContact {
        name: next_name("Contact", &taken),
        main: vec![s.main.clone()],
        secondary: vec![s.secondary.clone()],
        friction: 0.0,
        penalty_scale: None,
    }
}

/// A manual contact pair from picks across at least two bodies: the first body's faces are the
/// main side, every other picked face the secondary side.
#[must_use]
pub fn contact_from_picks(study: &FeaStudy, picks: &Picks) -> Option<WireContact> {
    let first = *picks.bodies().first()?;
    let main: Vec<WireFaceRef> = picks.refs.iter().filter(|r| r.body == first).cloned().collect();
    let secondary: Vec<WireFaceRef> = picks.refs.iter().filter(|r| r.body != first).cloned().collect();
    if main.is_empty() || secondary.is_empty() {
        return None;
    }
    let taken: Vec<&str> = study.contacts.iter().map(|c| c.name.as_str()).collect();
    Some(WireContact { name: next_name("Contact", &taken), main, secondary, friction: 0.0, penalty_scale: None })
}

/// Largest friction coefficient the panel offers (the engine accepts `0..=2`).
const MAX_PANEL_FRICTION: f64 = 2.0;

/// The Contact Pairs section of a multi-body nonlinear study: each pair (hover to see it, its
/// friction coefficient μ, remove), Suggest Contacts (the same touching-face search as ties),
/// and a manual pair from picked faces.
fn show_contacts_section(st: &mut State, session: &Session, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let labels = body_labels(study);
    ui.label(RichText::new("Contact Pairs").strong().size(t.font_small).color(t.text_dim));
    if !study.analysis.is_nonlinear() {
        ui.label(RichText::new("Contact pairs solve only in a Nonlinear study.").size(t.font_small).color(t.warning));
    } else if study.contacts.is_empty() {
        hint(
            ui,
            "Contact lets faces press together and separate (no pulling, no passing through): suggest pairs, or pick faces on two bodies and add one.",
        );
    }
    let mut next = study.contacts.clone();
    let mut changed = false;
    let mut remove: Option<usize> = None;
    for (i, c) in study.contacts.iter().enumerate() {
        let main: Vec<String> = c.main.iter().map(|r| ref_label(&labels, r)).collect();
        let secondary: Vec<String> = c.secondary.iter().map(|r| ref_label(&labels, r)).collect();
        let desc = format!("{}: {} ⇄ {}", c.name, main.join(", "), secondary.join(", "));
        let row = ui.push_id(("fx_fea_contact", i), |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").backing_on_hover_text("Remove this contact pair").clicked() {
                        remove = Some(i);
                    }
                    let saved_mu = if c.friction.is_finite() { c.friction } else { 0.0 };
                    let ctrl = format!("contact:friction:{i}");
                    if let Some(mu) = deferred_number_edit(&mut st.drag_drafts, &study.id, &ctrl, saved_mu, ui, |ui, v| {
                        let field = unit_number(v, 0.01).range(0.0..=MAX_PANEL_FRICTION).max_decimals(2).prefix("μ ");
                        unit_drag_value(ui, field, Some(FeaUnit::Scalar), Some(session.doc.as_ref()))
                            .backing_on_hover_text("Coulomb friction coefficient (0 = frictionless)")
                    }) && mu != c.friction
                        && let Some(slot) = next.get_mut(i)
                    {
                        slot.friction = mu.clamp(0.0, MAX_PANEL_FRICTION);
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(desc).size(t.font_small).color(t.text)).truncate());
                    });
                });
            })
        });
        if row.response.contains_pointer() {
            st.hovered_contact_idx = Some(i);
        }
    }
    if let Some(i) = remove
        && i < next.len()
    {
        next.remove(i);
        changed = true;
    }
    if changed {
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "contacts": next})));
    }
    if !study.analysis.is_nonlinear() {
        return;
    }
    let manual = contact_from_picks(study, picks);
    ui.horizontal(|ui| {
        let busy = st.is_suggesting();
        if ui
            .add_enabled(!busy, egui::Button::new("Suggest Contacts"))
            .backing_on_hover_text("Find facing faces between the study's bodies (the study is not changed until you confirm)")
            .clicked()
        {
            st.start_suggest_job(session, study.clone(), fx_fea_types::default_suggest_tolerance_m());
        }
        if ui
            .add_enabled(manual.is_some(), egui::Button::new("+ Contact"))
            .backing_on_hover_text("Make the picked faces a contact pair: the first body's faces against the other body's")
            .clicked()
            && let Some(c) = manual.clone()
        {
            let mut next = study.contacts.clone();
            next.push(c);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "contacts": next})));
        }
        if busy {
            ui.spinner();
        }
    });
}

/// A confirmed tie from a suggestion, named after the ties `study` has.
fn tie_from_suggestion(study: &FeaStudy, s: &WireTieSuggestion) -> WireTie {
    let taken: Vec<&str> = study.ties.iter().map(|t| t.name.as_str()).collect();
    WireTie { name: next_name("Tie", &taken), main: vec![s.main.clone()], secondary: vec![s.secondary.clone()], position_tolerance_m: None }
}

/// A manual tie from picks across at least two bodies: the first body's faces are the main side.
fn tie_from_picks(study: &FeaStudy, picks: &Picks) -> Option<WireTie> {
    let first = *picks.bodies().first()?;
    let main: Vec<WireFaceRef> = picks.refs.iter().filter(|r| r.body == first).cloned().collect();
    let secondary: Vec<WireFaceRef> = picks.refs.iter().filter(|r| r.body != first).cloned().collect();
    if main.is_empty() || secondary.is_empty() {
        return None;
    }
    let taken: Vec<&str> = study.ties.iter().map(|t| t.name.as_str()).collect();
    Some(WireTie { name: next_name("Tie", &taken), main, secondary, position_tolerance_m: None })
}

/// The Bonded Ties section: confirmed ties (hover to see them, remove), Suggest Ties (off the
/// window thread; candidates are confirmed one by one), and a manual tie from picked faces.
fn show_ties_section(st: &mut State, session: &Session, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let labels = body_labels(study);
    ui.label(RichText::new("Bonded Ties").strong().size(t.font_small).color(t.text_dim));
    if study.ties.is_empty() {
        hint(ui, "Bodies share no load until tied: suggest ties, or pick faces on two bodies and add a tie.");
    }
    let mut remove: Option<usize> = None;
    for (i, tie) in study.ties.iter().enumerate() {
        let main: Vec<String> = tie.main.iter().map(|r| ref_label(&labels, r)).collect();
        let secondary: Vec<String> = tie.secondary.iter().map(|r| ref_label(&labels, r)).collect();
        let desc = format!("{}: {} ↔ {}", tie.name, main.join(", "), secondary.join(", "));
        let row = ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").backing_on_hover_text("Remove this tie").clicked() {
                    remove = Some(i);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(desc).size(t.font_small).color(t.text)).truncate());
                });
            });
        });
        if row.response.contains_pointer() {
            st.hovered_tie_idx = Some(i);
        }
    }
    if let Some(i) = remove {
        let mut next = study.ties.clone();
        if i < next.len() {
            next.remove(i);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "ties": next})));
        }
    }

    let manual = tie_from_picks(study, picks);
    ui.horizontal(|ui| {
        let busy = st.is_suggesting();
        if ui
            .add_enabled(!busy, egui::Button::new("Suggest Ties"))
            .backing_on_hover_text("Find touching faces between the study's bodies (the study is not changed until you confirm)")
            .clicked()
        {
            st.start_suggest_job(session, study.clone(), fx_fea_types::default_suggest_tolerance_m());
        }
        if ui
            .add_enabled(manual.is_some(), egui::Button::new("+ Tie"))
            .backing_on_hover_text("Tie the picked faces: the first body's faces to the other body's")
            .clicked()
            && let Some(tie) = manual.clone()
        {
            let mut next = study.ties.clone();
            next.push(tie);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "ties": next})));
        }
        if busy {
            ui.spinner();
        }
    });
}

/// The touching-face suggestions of the last search, each confirmed one by one: as a bonded tie,
/// or (in a nonlinear study) as a contact pair.
fn show_pair_suggestions(st: &State, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let labels = body_labels(study);
    if st.tie_suggestions_study.as_deref() != Some(study.id.as_str()) {
        return;
    }
    if let Some(err) = &st.tie_suggest_error {
        ui.add(egui::Label::new(RichText::new(err).size(t.font_small).color(t.warning)).wrap());
    }
    let open: Vec<&WireTieSuggestion> = st.tie_suggestions.iter().filter(|s| !suggestion_confirmed(study, s)).collect();
    if open.is_empty() {
        if !st.is_suggesting() && st.tie_suggest_error.is_none() {
            hint(ui, "No touching faces found between the study's bodies.");
        }
        return;
    }
    let mut confirm: Option<WireTie> = None;
    let mut confirm_contact: Option<WireContact> = None;
    let nonlinear = study.analysis.is_nonlinear();
    for (k, s) in open.iter().enumerate() {
        ui.push_id(("fx_fea_tie_suggestion", k), |ui| {
            ui.horizontal_wrapped(|ui| {
                let text = format!("{} ↔ {}  {} mm", ref_label(&labels, &s.main), ref_label(&labels, &s.secondary), fmt_num(s.gap_m * 1e3));
                ui.label(RichText::new(text).size(t.font_small).color(t.text));
                if s.exact {
                    draw_pill(ui, "Exact", t.form_success, t.form_success_fill).backing_on_hover_text("The faces coincide on the same surface");
                } else {
                    draw_pill(ui, "Approx", t.warning, t.panel_header)
                        .backing_on_hover_text("The faces are close within the tolerance, not identical");
                }
                if ui.small_button("Confirm").backing_on_hover_text("Add this tie to the study").clicked() {
                    confirm = Some(tie_from_suggestion(study, s));
                }
                if nonlinear && ui.small_button("Contact").backing_on_hover_text("Add these faces as a contact pair instead of a tie").clicked() {
                    confirm_contact = Some(contact_from_suggestion(study, s));
                }
            });
        });
    }
    if let Some(tie) = confirm {
        let mut next = study.ties.clone();
        next.push(tie);
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "ties": next})));
    }
    if let Some(c) = confirm_contact {
        let mut next = study.contacts.clone();
        next.push(c);
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "contacts": next})));
    }
}

/// The study type (Static | Modal | Buckling) and its settings: the modal mode count and
/// frequency window, or the buckling mode count and shift.
fn show_analysis_section(
    drafts: &mut DragDrafts,
    session: &Session,
    study: &FeaStudy,
    picks: &Picks,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    let current = StudyKind::of(&study.analysis);
    let mut idx = current.index();
    let changed = ui.push_id(("fx_fea_study_kind", &study.id), |ui| study_type_picker(ui, "Study type", &mut idx)).inner;
    if changed && StudyKind::from_index(idx) != current {
        actions.push(("sim.study.update".to_owned(), kind_switch_params(study, StudyKind::from_index(idx))));
    }
    if let WireAnalysisType::NonlinearStatic { .. } = &study.analysis {
        show_nonlinear_settings(drafts, study, ui, actions);
        return;
    }
    if let WireAnalysisType::Buckle { modes, shift } = &study.analysis {
        show_buckle_settings(drafts, study, *modes, *shift, ui, actions);
        return;
    }
    if study.analysis.is_transient_thermal() {
        show_transient_settings(drafts, study, ui, actions);
        return;
    }
    if study.analysis.is_harmonic() {
        show_harmonic_settings(drafts, session, study, ui, actions);
        return;
    }
    if study.analysis.is_topology() {
        show_topology_settings(drafts, study, ui, actions);
        return;
    }
    if study.analysis.is_drop_test() {
        show_drop_settings(drafts, session, study, ui, actions);
        return;
    }
    if study.analysis.is_random_vibration() {
        show_psd_settings(drafts, session, study, ui, actions);
        return;
    }
    if study.analysis.is_cfd() {
        show_cfd_settings(drafts, session, study, picks, ui, actions);
        return;
    }
    if study.analysis.uses_thermal() {
        show_thermal_settings(drafts, session, study, ui, actions);
        return;
    }
    let WireAnalysisType::Modal { modes, min_hz, max_hz } = &study.analysis else {
        return;
    };
    let push = |actions: &mut Vec<(String, Value)>, modes: u32, min_hz: Option<f64>, max_hz: Option<f64>| {
        // A window the engine would refuse (min >= max) is not sent.
        if min_hz.zip(max_hz).is_none_or(|(lo, hi)| lo < hi) {
            let analysis = WireAnalysisType::Modal { modes, min_hz, max_hz };
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    };
    if let Some(n) = modes_stepper(drafts, &study.id, ui, *modes) {
        push(actions, n, *min_hz, *max_hz);
    }
    ui.horizontal_wrapped(|ui| {
        let mut window = [*min_hz, *max_hz];
        let mut changed = false;
        for (slot, (label, default)) in window.iter_mut().zip([("Min Hz", 0.0), ("Max Hz", 1000.0)]) {
            let mut on = slot.is_some();
            if ui.checkbox(&mut on, label).backing_on_hover_text("Limit the frequencies searched").changed() {
                *slot = on.then_some(default);
                changed = true;
            }
            if let Some(v) = slot.as_mut() {
                let lo = if label == "Max Hz" { 0.001 } else { 0.0 };
                let ctrl = format!("modal:{label}");
                if let Some(next_v) = deferred_number_edit(drafts, &study.id, &ctrl, *v, ui, |ui, val| {
                    let field = unit_number(val, 1.0).range(lo..=1e9).suffix(" Hz");
                    unit_drag_value(ui, field, Some(FeaUnit::FreqHz), Some(session.doc.as_ref()))
                }) {
                    *v = next_v;
                    changed = true;
                }
            }
        }
        if changed && window != [*min_hz, *max_hz] {
            push(actions, *modes, window[0], window[1]);
        }
    });
    if min_hz.zip(*max_hz).is_some_and(|(lo, hi)| lo >= hi) {
        ui.label(RichText::new("Min Hz must be below Max Hz").size(t.font_small).color(t.form_error));
    }
    if study.constraints.is_empty() {
        hint(ui, "Free-free modal (0 supports -> 6 rigid-body modes)");
    }
    if !crate::solve_density(session, study).is_some_and(|d| d.is_finite() && d > 0.0) {
        ui.label(RichText::new("The material has no density: set one to compute mass and frequencies.").size(t.font_small).color(t.warning));
    }
}

/// The `sim.study.update` params switching `study` to `kind` (its default settings). Contact
/// pairs solve only in a nonlinear study, fatigue loads stay constant only in a linear one, a fatigue
/// (S–N) evaluation comes only after a stress solve and the panel's thin-wall shell only in a static or
/// modal study, so leaving one drops them in the same update.
#[must_use]
pub fn kind_switch_params(study: &FeaStudy, kind: StudyKind) -> Value {
    let analysis = kind.default_analysis();
    let mut params = json!({"id": study.id, "analysis": analysis});
    if kind != StudyKind::Nonlinear && !study.contacts.is_empty() {
        params["contacts"] = json!([]);
    }
    if let Some(fatigue) = &study.fatigue {
        if !fx_engine_fea::supports_fatigue(&analysis) {
            params["clear_fatigue"] = json!(true);
        } else if fatigue.constant.is_some() && !takes_constant_loads(&analysis) {
            params["fatigue"] = json!(WireFatigueConfig { constant: None, ..fatigue.clone() });
        }
    }
    if study.shell.is_some() && !matches!(kind, StudyKind::Static | StudyKind::Modal) {
        params["clear_shell"] = json!(true);
    }
    params
}

/// Whether the panel offers a thin-wall shell for `study`: a single-body static or modal study
/// (or one that already has a shell, so it can be turned off).
#[must_use]
pub fn offers_shell(study: &FeaStudy) -> bool {
    !study.is_multibody() && (study.analysis.is_static() || study.analysis.is_modal() || study.shell.is_some())
}

/// Shell thickness of a new thin-wall shell (m).
pub const DEFAULT_SHELL_THICKNESS_M: f64 = 0.002;

/// The thin-wall shell: a toggle, its thickness and the faces it covers (the faces picked in the
/// 3D view: one skin, or the mid-surface, of each wall). Turning it on takes the current picks;
/// with none, the section asks for faces and Solve waits for them
/// ([`crate::shell_needs_faces`]): every face of the solid would make a closed box of
/// full-thickness shells, several times too stiff.
fn show_shell_section(drafts: &mut DragDrafts, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.push_id(("fx_fea_shell", &study.id), |ui| {
        let mut on = study.shell.is_some();
        if ui
            .checkbox(&mut on, RichText::new("Thin-Wall Shell").strong().size(t.font_small).color(t.text_dim))
            .backing_on_hover_text("Solve the walls as shell elements of one thickness instead of solid elements through them")
            .changed()
        {
            let params = if on {
                json!({"id": study.id, "shell": WireShellSection { face_names: picks.names.clone(), thickness_m: DEFAULT_SHELL_THICKNESS_M, offset: 0.0 }})
            } else {
                json!({"id": study.id, "clear_shell": true})
            };
            actions.push(("sim.study.update".to_owned(), params));
        }
        let Some(shell) = &study.shell else { return };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Thickness:").size(t.font_small).color(t.text_dim));
            let saved_mm = if shell.thickness_m.is_finite() { shell.thickness_m * 1e3 } else { DEFAULT_SHELL_THICKNESS_M * 1e3 };
            let max_mm = fx_engine_fea::MAX_SHELL_THICKNESS_M * 1e3;
            if let Some(mm) = deferred_number_edit(drafts, &study.id, "shell:thickness_mm", saved_mm, ui, |ui, v| {
                let field = unit_number(v, 0.05).range(0.01..=max_mm).max_decimals(3).suffix(" mm");
                unit_drag_value(ui, field, Some(FeaUnit::Mm), None)
            }) {
                let next = WireShellSection { thickness_m: mm * 1e-3, ..shell.clone() };
                if let Some(action) = shell_update(study, &next) {
                    actions.push(action);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let (faces, colour) = if shell.face_names.is_empty() {
                ("Faces: none yet. Select one skin (or the mid-surface) of each wall in the 3D view, then Pick Faces".to_owned(), t.warning)
            } else {
                (format!("Faces: {}", shell.face_names.join(", ")), t.text_dim)
            };
            ui.add(egui::Label::new(RichText::new(faces).size(t.font_small).color(colour)).wrap());
            if ui
                .add_enabled(!picks.is_empty(), egui::Button::new("Pick Faces"))
                .backing_on_hover_text("Make the shell from the faces picked in the 3D view: one skin, or the mid-surface, of each wall")
                .clicked()
            {
                let next = WireShellSection { face_names: picks.names.clone(), ..shell.clone() };
                if let Some(action) = shell_update(study, &next) {
                    actions.push(action);
                }
            }
        });
    });
}

/// The `sim.study.update` setting `study`'s shell to `next`, when it changes it and the engine
/// would accept it (thickness in `(0, 10]` m, offset in `[-0.5, 0.5]`).
#[must_use]
pub fn shell_update(study: &FeaStudy, next: &WireShellSection) -> Option<(String, Value)> {
    let (lo, hi) = fx_engine_fea::SHELL_OFFSET_RANGE;
    let valid = next.thickness_m.is_finite()
        && next.thickness_m > 0.0
        && next.thickness_m <= fx_engine_fea::MAX_SHELL_THICKNESS_M
        && next.offset.is_finite()
        && (lo..=hi).contains(&next.offset);
    (valid && study.shell.as_ref() != Some(next)).then(|| ("sim.study.update".to_owned(), json!({"id": study.id, "shell": next})))
}

/// A new fatigue (S–N) evaluation: fully reversed, a design life of 10⁶ cycles, with the strengths, the usual
/// surface and the mean stress correction on record for the alloy every body is made of. `None` when there are none:
/// they are not guessed.
#[must_use]
pub fn default_fatigue(materials: &[(String, WireMaterial)]) -> Option<WireFatigueConfig> {
    let known = shared_handbook_strengths(materials.iter().map(|(_, m)| m))?;
    Some(WireFatigueConfig { mean_stress: known.mean_stress, ..with_strengths(&blank_fatigue(), known) })
}

/// A new evaluation without strengths, which no study takes. Most tables give those of polished specimens, and few parts
/// are polished.
fn blank_fatigue() -> WireFatigueConfig {
    WireFatigueConfig {
        load_ratio: fx_fea_types::default_load_ratio(),
        ultimate_pa: 0.0,
        endurance_pa: 0.0,
        endurance_cycles: fx_fea_types::default_endurance_cycles(),
        design_cycles: fx_fea_types::default_design_cycles(),
        mean_stress: WireMeanStressCorrection::Goodman,
        sn_curve: Vec::new(),
        scatter: None,
        notch_material: None,
        constant: None,
        surface: Some(FatigueSurface::Machined),
    }
}

fn with_strengths(cfg: &WireFatigueConfig, known: &HandbookStrengths) -> WireFatigueConfig {
    WireFatigueConfig {
        ultimate_pa: known.ultimate_pa,
        endurance_pa: known.endurance_pa,
        endurance_cycles: known.endurance_cycles,
        surface: Some(known.surface),
        ..cfg.clone()
    }
}

/// The load ratio choices: fully reversed (`R = -1`), zero-based (`R = 0`) or a custom ratio.
const LOAD_RATIO_CHOICES: [&str; 3] = ["R = -1", "R = 0", "Custom"];
/// The mean stress corrections, in the selector's order.
const MEAN_STRESS_CHOICES: [(&str, WireMeanStressCorrection); 5] = [
    ("Goodman", WireMeanStressCorrection::Goodman),
    ("Gerber", WireMeanStressCorrection::Gerber),
    ("Soderberg", WireMeanStressCorrection::Soderberg),
    ("SWT", WireMeanStressCorrection::SmithWatsonTopper),
    ("None", WireMeanStressCorrection::None),
];

/// The `sim.study.update` setting `study`'s fatigue evaluation to `next`, when it changes it and
/// the engine would accept it.
#[must_use]
pub fn fatigue_update(study: &FeaStudy, next: &WireFatigueConfig) -> Option<(String, Value)> {
    let with_next = FeaStudy { fatigue: Some(next.clone()), ..study.clone() };
    let valid =
        fx_engine_fea::fatigue_problem(next).is_none() && fx_engine_fea::supports_fatigue(&study.analysis) && constant_problem(&with_next).is_none();
    (valid && study.fatigue.as_ref() != Some(next)).then(|| ("sim.study.update".to_owned(), json!({"id": study.id, "fatigue": next})))
}

/// The scatter a design curve starts with: the widest of the three sheet alloys of NACA TN 2324
/// and the usual two standard deviations.
const DEFAULT_SCATTER: WireFatigueScatter = WireFatigueScatter { log_life_sd: 0.36, survival_percent: 97.7, tests: None };
/// Rows of a measured S–N curve shown at once; the list scrolls past them.
const SN_ROWS_SHOWN: usize = 8;

/// The typed `points` in order of life, if the engine accepts them as the measured curve of `cfg`.
fn usable_sn_curve(cfg: &WireFatigueConfig, points: &[WireSnPoint]) -> Option<Vec<WireSnPoint>> {
    let mut sn_curve = points.to_vec();
    sn_curve.sort_by(|a, b| a.cycles.total_cmp(&b.cycles));
    let with_curve = WireFatigueConfig { sn_curve, ..cfg.clone() };
    fx_engine_fea::fatigue_problem(&with_curve).is_none().then_some(with_curve.sn_curve)
}

/// What was typed into a field that shows `saved` as `shown`: `None` when the field was only entered and
/// left, so a value with more digits than the field shows is not rounded.
fn typed_value(new: Option<f64>, saved: f64, shown: impl Fn(f64) -> String) -> Option<f64> {
    typed_within(new, saved, (f64::NEG_INFINITY, f64::INFINITY), shown)
}

/// [`typed_value`] for a field with limits that are not round: it moves the shown value to the nearer one.
fn typed_within(new: Option<f64>, saved: f64, (lo, hi): (f64, f64), shown: impl Fn(f64) -> String) -> Option<f64> {
    let left_alone = shown(saved).parse::<f64>().ok().map(|v| v.min(hi).max(lo));
    new.filter(|n| left_alone != Some(*n))
}

/// The measured S–N curve: one row of cycles and amplitude (MPa) per point, or a note that the curve is
/// assumed. Points that do not form a curve yet wait in `draft` ([`FatigueDraft::points`]) with a warning.
/// Returns whether a point changed.
fn show_sn_curve(drafts: &mut DragDrafts, study_id: &str, next: &WireFatigueConfig, draft: &mut Option<Vec<WireSnPoint>>, ui: &mut egui::Ui) -> bool {
    let t = Tokens::get();
    let small = |text: &str| RichText::new(text).size(t.font_small).color(t.text_dim);
    let mut points = draft.clone().unwrap_or_else(|| next.sn_curve.clone());
    let before = points.clone();
    ui.horizontal_wrapped(|ui| {
        let title = if points.is_empty() {
            "S–N curve: assumed from S_ut and S_e".to_owned()
        } else {
            format!("S–N curve: {} measured points", points.len())
        };
        ui.label(small(&title))
            .backing_on_hover_text("For smooth specimens tested at R = −1, enter each stress amplitude and the cycles to failure.");
        if points.len() < fx_engine_fea::MAX_SN_POINTS && ui.small_button("Add Point").clicked() {
            points.push(WireSnPoint { cycles: 0.0, amplitude_pa: 0.0 });
        }
        if !points.is_empty() && ui.small_button("Remove").clicked() {
            points.clear();
        }
    });
    if !points.is_empty() {
        let mut removed = None;
        let row_height = ui.spacing().interact_size.y;
        let list = egui::ScrollArea::vertical()
            .id_salt(("fx_fea_sn_curve", study_id))
            .max_height((row_height + ui.spacing().item_spacing.y) * SN_ROWS_SHOWN as f32)
            .auto_shrink([false, true]);
        list.show_rows(ui, row_height, points.len(), |ui, rows| {
            for i in rows {
                let Some(point) = points.get_mut(i) else { continue };
                ui.push_id(i, |ui| {
                    ui.horizontal(|ui| {
                        let control = format!("fatigue:sn_cycles:{i}");
                        let cycles = deferred_number_edit(drafts, study_id, &control, point.cycles, ui, |ui, v| {
                            let speed = (v.abs() * 0.01).max(1.0);
                            let field = egui::DragValue::new(v).speed(speed).range(0.0..=1e12);
                            let field = field.custom_formatter(|x, _| fmt_cycles_exact(x)).suffix(" cycles");
                            unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
                        });
                        if let Some(n) = typed_value(cycles, point.cycles, fmt_cycles_exact) {
                            point.cycles = n;
                        }
                        let control = format!("fatigue:sn_mpa:{i}");
                        let saved_mpa = point.amplitude_pa * 1e-6;
                        let mpa = deferred_number_edit(drafts, study_id, &control, saved_mpa, ui, |ui, v| {
                            let field = egui::DragValue::new(v).speed(1.0).range(0.0..=1e5).max_decimals(3);
                            unit_drag_value(ui, field.suffix(" MPa"), Some(FeaUnit::PressureMPa), None)
                        });
                        if let Some(mpa) = typed_value(mpa, saved_mpa, |v| format!("{v:.3}")) {
                            point.amplitude_pa = mpa * 1e6;
                        }
                        if ui.small_button("×").backing_on_hover_text("Remove this point").clicked() {
                            removed = Some(i);
                        }
                    });
                });
            }
        });
        if let Some(i) = removed {
            points.remove(i);
        }
    }
    let edited = points != before;
    if edited || draft.is_some() {
        if usable_sn_curve(next, &points).is_none() {
            let text = if points.is_empty() {
                "The current curve stays active. To remove it, lower S_e below 90% of S_ut or turn off the design curve."
            } else {
                "The last complete curve stays active. Enter at least two points between S_e and S_ut with more cycles at \
                    each lower stress amplitude."
            };
            warning_text(ui, text);
        }
        *draft = Some(points);
    }
    edited
}

/// A small wrapped warning.
fn warning_text(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get();
    ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(t.warning)).wrap());
}

/// A cycle count with every digit, short enough for a field: `1300`, `5.8868e6`.
fn fmt_cycles_exact(cycles: f64) -> String {
    if cycles.abs() < 1e5 { format!("{cycles}") } else { format!("{cycles:e}") }
}

/// The design curve (scatter of the tests, share of surviving parts, number of tests) and the
/// material group of the estimate for small notches; both are off unless set. A design curve without a
/// usable number of tests waits in `draft` ([`FatigueDraft::scatter`]) with a warning.
fn show_fatigue_options(
    drafts: &mut DragDrafts,
    study_id: &str,
    next: &mut WireFatigueConfig,
    draft: &mut Option<WireFatigueScatter>,
    ui: &mut egui::Ui,
) {
    let t = Tokens::get();
    let small = |text: &str| RichText::new(text).size(t.font_small).color(t.text_dim);
    ui.horizontal_wrapped(|ui| {
        // A flat assumed curve has no design curve below it: the engine refuses the setting.
        let with_scatter = WireFatigueConfig { scatter: Some(DEFAULT_SCATTER), ..next.clone() };
        let allowed = next.scatter.is_some() || fx_engine_fea::fatigue_problem(&with_scatter).is_none();
        if !allowed {
            *draft = None;
        }
        let mut on = next.scatter.is_some() || draft.is_some();
        let toggle = ui.add_enabled(allowed, egui::Checkbox::new(&mut on, small("Design curve")));
        if toggle
            .backing_on_hover_text(
                "The design curve accounts for scatter around the median life. All results then use this lower curve. The \
                    correction to S_e assumes at least 8% standard deviation, typical of steel.",
            )
            .changed()
        {
            *draft = on.then_some(DEFAULT_SCATTER);
            next.scatter = None;
        }
        let Some(shown) = draft.or(next.scatter) else { return };
        let mut scatter = shown;
        ui.label(small("Scatter:")).backing_on_hover_text(
            "Standard deviation of log10(life) around the curve. NACA TN 2324 reported 0.04 to 0.36 for three aluminum \
                and steel sheets.",
        );
        let sd = deferred_number_edit(drafts, study_id, "fatigue:scatter_sd", shown.log_life_sd, ui, |ui, v| {
            let field = egui::DragValue::new(v).speed(0.005).range(0.01..=fx_engine_fea::MAX_LOG_LIFE_SD).max_decimals(3);
            unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
        });
        if let Some(sd) = typed_value(sd, shown.log_life_sd, |v| format!("{v:.3}")) {
            scatter.log_life_sd = sd;
        }
        ui.label(small("Survival:"))
            .backing_on_hover_text("Share of parts that must reach the design life. 97.7% is two standard deviations below the median.");
        let (lo, hi) = fx_engine_fea::SURVIVAL_PERCENT_RANGE;
        let percent = deferred_number_edit(drafts, study_id, "fatigue:survival", shown.survival_percent, ui, |ui, v| {
            let field = egui::DragValue::new(v).speed(0.1).range(lo..=hi).max_decimals(2).suffix(" %");
            unit_drag_value(ui, field, Some(FeaUnit::Percent), None)
        });
        if let Some(percent) = typed_value(percent, shown.survival_percent, |v| format!("{v:.2}")) {
            scatter.survival_percent = percent;
        }
        ui.label(small("Tests:")).backing_on_hover_text(
            "Enter the number of specimens that failed, at least 5. The design curve accounts for sample size. Its 95% \
                confidence level applies only within the tested stress range.",
        );
        let saved_tests = f64::from(shown.tests.unwrap_or_default());
        if let Some(n) = deferred_number_edit(drafts, study_id, "fatigue:scatter_tests", saved_tests, ui, |ui, v| {
            let field = egui::DragValue::new(v).speed(0.2).range(0.0..=1e5).max_decimals(0);
            let field = field.custom_formatter(|x, _| if x < 0.5 { "—".to_owned() } else { format!("{x:.0}") });
            unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
        }) {
            scatter.tests = Some(n.round() as u32).filter(|n| *n > 0);
        }
        // Too few tests wait with the reason; they are not rounded up to more than were run. A study saved
        // without a number of tests keeps its design curve.
        let untested = scatter.tests.is_none() && next.scatter.is_some_and(|s| s.tests.is_none());
        if scatter != shown {
            let usable = untested || scatter.tests.is_some_and(|n| n >= fx_engine_fea::MIN_SCATTER_TESTS);
            *draft = (!usable).then_some(scatter);
            if usable {
                next.scatter = Some(scatter);
            }
        }
    });
    if draft.is_some() {
        warning_text(
            ui,
            "The previous settings stay active. Enter the number of failed specimens used to obtain the curve and \
                scatter, at least 5.",
        );
    } else if next.scatter.is_some() && next.sn_curve.is_empty() {
        warning_text(ui, "The S–N curve is assumed, so this share of surviving parts does not hold. Enter a measured curve.");
    } else if next.scatter.is_some_and(|s| s.tests.is_none()) {
        warning_text(
            ui,
            "Enter the number of specimens that failed. Without a count the design curve ignores uncertainty from \
                sample size.",
        );
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(small("Small notches:")).backing_on_hover_text(
            "Estimate life at small, sharp notches with Neuber’s correction. Select steel, heat-treated aluminum (T) or \
                annealed or strain-hardened aluminum (O or H). This estimate does not affect the pass or fail result.",
        );
        for (label, material) in [
            ("Off", None),
            ("Steel", Some(WireNotchMaterial::Steel)),
            ("Al (T)", Some(WireNotchMaterial::AluminiumHeatTreated)),
            ("Al (O, H)", Some(WireNotchMaterial::AluminiumStrainHardened)),
        ] {
            if ui.selectable_label(next.notch_material == material, RichText::new(label).size(t.font_small)).clicked() {
                next.notch_material = material;
            }
        }
    });
}

/// What the strength fields accept.
#[derive(Clone, Copy, PartialEq)]
enum StrengthLimits {
    /// Anything, 0 for not typed yet: the evaluation waits and nothing typed is moved.
    New,
    /// What the study accepts. Below an assumed curve (`falling`) a design curve needs it to fall.
    Study { falling: bool },
}

/// `S_ut` and `S_e` (MPa) with the cycles `S_e` holds for.
fn show_strengths(drafts: &mut DragDrafts, study_id: &str, next: &mut WireFatigueConfig, limits: StrengthLimits, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let small = |text: &str| RichText::new(text).size(t.font_small).color(t.text_dim);
    let new = limits == StrengthLimits::New;
    // A measured curve must stay between S_e and S_ut.
    let (curve_low, curve_high) = match (next.sn_curve.last(), next.sn_curve.first()) {
        (Some(last), Some(first)) => (last.amplitude_pa, first.amplitude_pa),
        _ => (f64::INFINITY, 0.0),
    };
    let share = if limits == (StrengthLimits::Study { falling: true }) { 0.899 } else { 1.0 };
    let highest_se = |ultimate_pa: f64| if new { 1e11 } else { ultimate_pa * share };
    let stress = |drafts: &mut DragDrafts, control: &str, saved_mpa: f64, (lo, hi): (f64, f64), ui: &mut egui::Ui| {
        let typed = deferred_number_edit(drafts, study_id, control, saved_mpa, ui, |ui, v| {
            let field = egui::DragValue::new(v).speed(1.0).range(lo..=hi).max_decimals(1).suffix(" MPa");
            let empty = |x: f64| if x > 0.0 { format!("{}", (x * 10.0).round() / 10.0) } else { "—".to_owned() };
            let field = if new { field.custom_formatter(move |x, _| empty(x)) } else { field };
            unit_drag_value(ui, field, Some(FeaUnit::PressureMPa), None)
        });
        typed_within(typed, saved_mpa, (lo, hi), |v| format!("{v:.1}"))
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(small("S_ut:")).backing_on_hover_text("Ultimate tensile strength");
        let least = if new { 0.0 } else { (curve_high * 1e-6).max(1.0) };
        if let Some(ult) = stress(drafts, "fatigue:sut_mpa", next.ultimate_pa * 1e-6, (least, 1e5), ui) {
            next.ultimate_pa = (ult * 1e6).max(curve_high);
            next.endurance_pa = next.endurance_pa.min(highest_se(next.ultimate_pa));
        }
        ui.label(small("S_e:"))
            .backing_on_hover_text("At R = −1, half of the smooth specimens survive the specified number of cycles at this stress amplitude.");
        let least = if new { 0.0 } else { 0.1 };
        let highest = highest_se(next.ultimate_pa).min(curve_low) * 1e-6;
        if let Some(se) = stress(drafts, "fatigue:se_mpa", next.endurance_pa * 1e-6, (least, highest), ui) {
            next.endurance_pa = (se * 1e6).min(curve_low);
        }
        ui.label(small("at")).backing_on_hover_text(
            "Enter the number of cycles for S_e. The steel model assumes an endurance limit. For other materials, the \
                model gives a lower bound on life below S_e. The Aluminum 6061-T6 preset uses 500 million cycles.",
        );
        let least = fx_engine_fea::MIN_ENDURANCE_CYCLES * 1.001;
        let cycles = deferred_number_edit(drafts, study_id, "fatigue:se_cycles", next.endurance_cycles, ui, |ui, v| {
            let speed = (v.abs() * 0.01).max(1.0);
            let field = egui::DragValue::new(v).speed(speed).range(least..=1e12);
            let field = field.custom_formatter(|x, _| fmt_cycles_exact(x)).suffix(" cycles");
            unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
        });
        if let Some(n) = typed_value(cycles, next.endurance_cycles, fmt_cycles_exact) {
            next.endurance_cycles = n;
        }
    });
}

/// Where the strengths of `cfg` came from when nobody typed them, and whether they fit `materials`. The
/// button puts in the ones on record for the material where those are not in use and the study would
/// take them. `own`: the study's material.
/// Return whether these strengths could be confirmed without first replacing an incompatible or guessed curve.
fn show_strength_origin(next: &mut WireFatigueConfig, own: &WireMaterial, materials: &[(String, WireMaterial)], ui: &mut egui::Ui) -> bool {
    let t = Tokens::get();
    let origin = strength_origin(next, materials.iter().map(|(_, m)| m).chain([own]));
    let warning = match origin {
        None => return true,
        Some(StrengthOrigin::OldGuess) => "S_ut and S_e are a guess from an older version, not data. Enter handbook or measured values.".to_owned(),
        Some(StrengthOrigin::Handbook(of)) => {
            let text = format!("Filled in for {}: {}.", of.alloy, of.source);
            let line = egui::Label::new(RichText::new(text).size(t.font_small).color(t.text_dim)).wrap();
            ui.add(line);
            let Some((_, other)) = materials.iter().find(|(_, m)| handbook_strengths(m) != Some(of)) else { return true };
            format!("The study is solved with {}. Enter its own strengths.", other.name)
        }
    };
    warning_text(ui, &warning);
    offer_handbook(next, materials, ui);
    false
}

fn offer_handbook(next: &mut WireFatigueConfig, materials: &[(String, WireMaterial)], ui: &mut egui::Ui) {
    let known = shared_handbook_strengths(materials.iter().map(|(_, m)| m)).map(|h| (h, with_strengths(next, h)));
    if let Some((known, cfg)) = known.filter(|(_, cfg)| fx_engine_fea::fatigue_problem(cfg).is_none())
        && ui.small_button(format!("Use Values for {}", known.alloy)).clicked()
    {
        *next = cfg;
    }
}

/// The surface of the part, with the strength that it leaves. A study stored before the setting has none, and says so.
fn show_surface(cfg: &mut WireFatigueConfig, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let small = |text: &str| RichText::new(text).size(t.font_small);
    ui.horizontal_wrapped(|ui| {
        ui.label(small("Surface:").color(t.text_dim)).backing_on_hover_text(
            "Select the surface finish to reduce S_e by the Marin factor for steel. For other metals this is an \
                estimate. Choose the first option if the entered S_e already includes the finish.",
        );
        for (label, surface) in [
            ("Polished, or already in S_e", FatigueSurface::Polished),
            ("Ground", FatigueSurface::Ground),
            ("Machined or cold-drawn", FatigueSurface::Machined),
            ("Hot-rolled", FatigueSurface::HotRolled),
            ("Forged", FatigueSurface::Forged),
        ] {
            if ui.selectable_label(cfg.surface == Some(surface), small(label)).clicked() {
                cfg.surface = Some(surface);
            }
        }
    });
    if !(cfg.ultimate_pa > 0.0 && cfg.endurance_pa > 0.0) {
        return;
    }
    let mpa = |pa: f64| format!("{:.0} MPa", pa * 1e-6);
    let Some(surface) = cfg.surface else {
        let of = |surface| mpa(cfg.endurance_pa * surface_share(surface, cfg.ultimate_pa));
        let [machined, rolled] = [FatigueSurface::Machined, FatigueSurface::HotRolled].map(of);
        warning_text(ui, &format!("The surface is not chosen, so S_e is used as entered. Machined would give {machined}, hot-rolled {rolled}."));
        return;
    };
    let text = if surface == FatigueSurface::Polished {
        return;
    } else if cfg.sn_curve.is_empty() {
        let share = format!("{:.2}", surface_share(surface, cfg.ultimate_pa));
        format!("S_e used: {} ({share} of {}).", mpa(used_endurance_pa(cfg)), mpa(cfg.endurance_pa))
    } else {
        "The measured curve already includes the specimen finish. No extra surface correction applies.".to_owned()
    };
    ui.add(egui::Label::new(small(&text).color(t.text_dim)).wrap());
}

/// Which loads stay constant while the others go through the load cycle, where more than one thing makes stress and their
/// stresses add up: a chip for each, and one for none of them. The last changing one cannot stay constant too.
fn show_constant_loads(cfg: &mut WireFatigueConfig, study: &FeaStudy, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let small = |text: &str| RichText::new(text).size(t.font_small);
    let sources = stress_sources(study);
    if sources.len() < 2 || !takes_constant_loads(&study.analysis) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(small("Stays constant:").color(t.text_dim)).backing_on_hover_text(FATIGUE_CONSTANT_TIP);
        let given = cfg.constant.clone();
        let constant = given.clone().unwrap_or_default();
        let is_none = given.as_ref() == Some(&WireFatigueConstant::default());
        if ui.selectable_label(is_none, small("Cycle all")).clicked() {
            cfg.constant = Some(WireFatigueConstant::default());
        }
        let changing = sources.iter().filter(|s| !s.stays(&constant)).count();
        for (i, source) in sources.iter().enumerate() {
            let (label, is_unique) = match *source {
                StressSource::Load(name) => (name.to_owned(), study.loads.iter().filter(|l| l.name() == name).count() == 1),
                StressSource::Temperature => ("Temperature change".to_owned(), true),
                StressSource::Support(name) => (format!("{name} (movement)"), study.constraints.iter().filter(|c| c.name() == name).count() == 1),
            };
            let stays = source.stays(&constant);
            let enabled = stays || (is_unique && changing > 1);
            let tip = if is_unique { FATIGUE_CONSTANT_TIP } else { "Two have this name. Rename one first." };
            let chip = ui.push_id(("fx_fea_constant_chip", i), |ui| {
                ui.add_enabled(enabled, egui::Button::selectable(stays, small(&label))).backing_on_hover_text(tip).clicked()
            });
            if chip.inner {
                let mut next = constant.clone();
                source.set(&mut next, !stays);
                cfg.constant = Some(next);
            }
        }
    });
    if cfg.constant.is_none() {
        warning_text(ui, "Select the loads that stay constant or choose Cycle all. Cycling all loads can overestimate life.");
    }
}

/// The strengths of an evaluation that waits for them, with the reason. Returns it with what was typed.
fn show_new_fatigue(
    drafts: &mut DragDrafts,
    study_id: &str,
    mut new: WireFatigueConfig,
    materials: &[(String, WireMaterial)],
    ui: &mut egui::Ui,
) -> WireFatigueConfig {
    let names: BTreeSet<&str> = materials.iter().map(|(_, m)| m.name.as_str()).collect();
    let names = names.into_iter().collect::<Vec<_>>().join(", ");
    let text = if materials.iter().all(|(_, m)| handbook_strengths(m).is_none()) {
        format!(
            "Not evaluated yet. No fatigue strengths are on record for {names}. Enter S_ut and the smaller S_e of your \
                material."
        )
    } else {
        format!(
            "Not evaluated yet. The bodies are of different materials ({names}), and one pair of strengths serves them \
                all. Enter S_ut and the smaller S_e."
        )
    };
    warning_text(ui, &text);
    show_strengths(drafts, study_id, &mut new, StrengthLimits::New, ui);
    show_surface(&mut new, ui);
    new
}

/// The fatigue (S–N) evaluation, folded: an enable toggle, the load ratio, the mean stress
/// correction, the loads that stay constant, the ultimate and endurance strengths, the surface, the
/// measured curve, the design curve, the notch material and the design life (cycles). `materials`: what the bodies are solved with
/// ([`crate::solve_materials`]). Enabled for a material without strengths on record, it stays a draft
/// until both are typed, and then reaches the study as one change.
fn show_fatigue_section(
    drafts: &mut DragDrafts,
    fatigue_drafts: &mut FatigueDrafts,
    study: &FeaStudy,
    materials: &[(String, WireMaterial)],
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    egui::CollapsingHeader::new(RichText::new("Fatigue (S–N)").strong().size(t.font_small).color(t.text_dim))
        .id_salt(("fx_fea_fatigue", &study.id))
        .default_open(study.fatigue.is_some())
        .show(ui, |ui| {
            // Strengths on record for a material set meanwhile end the wait for typed ones.
            let waits = |d: &FatigueDraft| d.new.is_none() || default_fatigue(materials).is_none();
            let mut draft = fatigue_drafts.remove(&study.id).filter(|d| d.base == study.fatigue && waits(d));
            let mut on = study.fatigue.is_some() || draft.as_ref().is_some_and(|d| d.new.is_some());
            if ui.checkbox(&mut on, "Enable").backing_on_hover_text("Estimate the cycles to failure under a repeated load").changed() {
                draft = None;
                if study.fatigue.is_some() {
                    actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "clear_fatigue": true})));
                } else if let Some(fatigue) = default_fatigue(materials).filter(|_| on) {
                    actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "fatigue": fatigue})));
                } else if on {
                    draft = Some(FatigueDraft { base: None, new: Some(blank_fatigue()), points: None, scatter: None });
                }
            }
            let Some(current) = &study.fatigue else {
                if let Some(new) = draft.and_then(|d| d.new) {
                    let new = show_new_fatigue(drafts, &study.id, new, materials, ui);
                    match fatigue_update(study, &new) {
                        Some(update) => actions.push(update),
                        None => {
                            fatigue_drafts.insert(study.id.clone(), FatigueDraft { base: None, new: Some(new), points: None, scatter: None });
                        }
                    }
                }
                return;
            };
            let (mut points, mut scatter) = draft.map_or((None, None), |d| (d.points, d.scatter));
            let mut next = current.clone();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Load ratio:").size(t.font_small).color(t.text_dim))
                    .backing_on_hover_text("R = minimum / maximum load over one cycle: -1 fully reversed, 0 on and off");
                let mut idx = if next.load_ratio == -1.0 {
                    0
                } else if next.load_ratio == 0.0 {
                    1
                } else {
                    2
                };
                let segments = solidcraft_ui_kit::Segments { small: true, compact: true, ..Default::default() };
                if solidcraft_ui_kit::segmented(ui, &mut idx, &LOAD_RATIO_CHOICES, segments) {
                    next.load_ratio = match idx {
                        0 => -1.0,
                        1 => 0.0,
                        _ => 0.5,
                    };
                }
                if idx == 2 {
                    let (lo, hi) = fx_engine_fea::FATIGUE_LOAD_RATIO_RANGE;
                    let ratio = deferred_number_edit(drafts, &study.id, "fatigue:load_ratio", next.load_ratio, ui, |ui, v| {
                        let field = egui::DragValue::new(v).speed(0.01).range(lo..=hi).max_decimals(2);
                        unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
                    });
                    if let Some(r) = typed_value(ratio, next.load_ratio, |v| format!("{v:.2}")) {
                        next.load_ratio = r;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Mean stress:").size(t.font_small).color(t.text_dim))
                    .backing_on_hover_text("How a mean stress shortens the life at a given alternating stress");
                let labels = MEAN_STRESS_CHOICES.map(|(label, _)| label);
                let mut idx = MEAN_STRESS_CHOICES.iter().position(|(_, m)| *m == next.mean_stress).unwrap_or(0);
                let segments = solidcraft_ui_kit::Segments { small: true, compact: true, ..Default::default() };
                // Its own id: segments are told apart by their place only, as those of the load ratio are.
                let changed = ui.push_id("mean_stress", |ui| solidcraft_ui_kit::segmented(ui, &mut idx, &labels, segments)).inner;
                if changed && let Some((_, m)) = MEAN_STRESS_CHOICES.get(idx) {
                    next.mean_stress = *m;
                }
            });
            show_constant_loads(&mut next, study, ui);
            // A design curve below an assumed one needs it to fall.
            let falling = next.sn_curve.is_empty() && (next.scatter.is_some() || scatter.is_some());
            show_strengths(drafts, &study.id, &mut next, StrengthLimits::Study { falling }, ui);
            let can_confirm = show_strength_origin(&mut next, &study.material, materials, ui);
            let mismatch = can_confirm && fx_engine_fea::fatigue_data::needs_material_confirmation(study, materials.iter().map(|(_, m)| m));
            if mismatch {
                warning_text(ui, "Check the S–N curve and surface finish for the current materials before using this life estimate.");
                offer_handbook(&mut next, materials, ui);
            }
            show_surface(&mut next, ui);
            let points_edited = show_sn_curve(drafts, &study.id, &next, &mut points, ui);
            show_fatigue_options(drafts, &study.id, &mut next, &mut scatter, ui);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Design N:").size(t.font_small).color(t.text_dim)).backing_on_hover_text("Load cycles the part must survive");
                let cycles = deferred_number_edit(drafts, &study.id, "fatigue:design_cycles", next.design_cycles, ui, |ui, v| {
                    let field = egui::DragValue::new(v).speed(1000.0).range(1.0..=1e12).custom_formatter(|x, _| format!("{x:.2e}"));
                    unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
                });
                if let Some(n) = typed_value(cycles, next.design_cycles, |v| format!("{v:.2e}")) {
                    next.design_cycles = n;
                }
                ui.label(RichText::new("cycles").size(t.font_small).color(t.text_dim));
            });
            // Typed points go in only together with an edit, never by themselves.
            if (points_edited || next != *current)
                && let Some(curve) = points.as_ref().and_then(|p| usable_sn_curve(&next, p))
            {
                next.sn_curve = curve;
                points = None;
            }
            let update = fatigue_update(study, &next);
            // Do not approve a curve while edits shown on screen are still pending.
            if mismatch
                && on
                && next == *current
                && points.is_none()
                && scatter.is_none()
                && ui.small_button("Confirm curve for current materials").clicked()
            {
                actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "confirm_fatigue_materials": true})));
            }
            if points.is_some() || scatter.is_some() {
                let base = Some(if update.is_some() { next } else { current.clone() });
                fatigue_drafts.insert(study.id.clone(), FatigueDraft { base, new: None, points, scatter });
            }
            actions.extend(update);
        });
}

/// The fatigue results' text lines and whether each is a warning: the shortest life, the
/// largest damage (past 1: fails before the design life), the design-life fatigue safety factor
/// (evaluated at `design_cycles`), and — when present — the separate infinite-life endurance
/// safety factor. With a design curve the shortest life says so and the median one follows it; the
/// estimate for small notches comes last.
#[must_use]
pub fn fatigue_result_lines(f: &WireFatigueSummary) -> Vec<(String, bool)> {
    const CAP: f64 = fx_engine_fea::report_html::INFINITE_LIFE_CYCLES;
    // Only the worker's flag says a life is infinite: `min_life_cycles` is capped at 10⁹ for
    // display, so a finite life at the cap is "at least" that many cycles.
    // For a material without an endurance limit the life ends at the cycles its strength is known at.
    let cycles = |n: f64, infinite: bool| {
        if f.longer_than(n) {
            format!("longer than {n:.2e} cycles")
        } else if infinite {
            "Infinite (≥10⁹)".to_owned()
        } else if !n.is_finite() {
            "Unknown".to_owned()
        } else if n >= CAP {
            format!("≥{CAP:.2e} cycles")
        } else {
            format!("{n:.2e} cycles")
        }
    };
    let life = cycles(f.min_life_cycles, f.infinite_life);
    // Nothing shows that the part reaches a design life past those cycles.
    let unknown = f.longer_than(f.min_life_cycles) && f.design_cycles > f.min_life_cycles;
    let damage_warn = !f.max_damage.is_finite() || f.max_damage > 1.0;
    let sf_warn = !f.min_fatigue_sf.is_finite() || f.min_fatigue_sf < 1.0;
    let design_label = if f.design_cycles.is_finite() && f.design_cycles > 0.0 {
        format!("Min Design-Life SF (at {:.2e} cycles): {}", f.design_cycles, fmt_value(f.min_fatigue_sf as f32))
    } else {
        format!("Min Design-Life SF: {}", fmt_value(f.min_fatigue_sf as f32))
    };
    let shortest = if f.median_life_cycles.is_some() { format!("Shortest life on the design curve: {life}") } else { format!("Min Life: {life}") };
    let mut lines =
        vec![(shortest, damage_warn || unknown), (format!("Max Damage: {}", fmt_value(f.max_damage as f32)), damage_warn), (design_label, sf_warn)];
    if let Some(end_sf) = f.endurance_safety_factor.filter(|v| v.is_finite()) {
        let against =
            f.life_beyond_cycles.map_or_else(|| "Endurance Limit SF (∞ life)".to_owned(), |n| format!("SF against S_e (at {n:.2e} cycles)"));
        lines.push((format!("{against}: {}", fmt_value(end_sf as f32)), false));
    }
    // A life that is only known to be longer than some cycles says nothing about the margin.
    let finite = |n: f64| !f.infinite_life && n.is_finite() && !f.longer_than(n);
    if let Some(g) = f.governing.as_ref().filter(|g| finite(g.life_at_110_percent_cycles)) {
        lines.push((format!("With 10% more stress: {:.2e} cycles", g.life_at_110_percent_cycles), false));
    }
    if let Some(n) = f.median_life_cycles {
        lines.insert(1, (format!("Shortest life on the median curve: {}", cycles(n, n == CAP)), false));
    }
    if let Some(n) = f.notch_estimate.as_ref().map(|e| e.life_cycles) {
        lines.push((format!("With an allowance for small notches: {}. An estimate, not a safe life.", cycles(n, n == CAP)), false));
    }
    if let Some(cycle) = f.cycle {
        let peak = fmt_num(cycle.max_von_mises_pa * 1e-6);
        if cycle.diagnostic() {
            for (_, warn) in &mut lines {
                *warn = true;
            }
            lines.insert(0, (format!("Cycle peak {peak} MPa. Check warnings before using the life estimate."), true));
        } else {
            lines.push((format!("Cycle peak {peak} MPa"), false));
        }
    }
    lines
}

/// The fatigue (S–N) results card. A part that passes and may be welded says that its life is that of the plain metal.
fn show_fatigue_results(ui: &mut egui::Ui, f: &WireFatigueSummary, notes: &[String], value_color: Color32) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Fatigue (S–N)").strong().size(t.font_small).color(t.text));
    let lines = fatigue_result_lines(f);
    let passes = lines.iter().all(|(_, warn)| !warn);
    for (text, warn) in lines {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    if passes && notes.iter().any(|n| n == WELD_NOTE) {
        hint(
            ui,
            "This is the life of the plain metal. A welded joint needs the curve of its weld class (BS 7608 or IIW) and \
                usually lasts far less.",
        );
    }
}

/// The nonlinear static settings: large deformation, line search, the first load step (as a
/// percentage of the full load), the most increments, the arc-length (Riks) continuation and the
/// bolt preload sequence (the two exclude each other).
fn show_nonlinear_settings(drafts: &mut DragDrafts, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let WireAnalysisType::NonlinearStatic { nonlinear_geometry, initial_increment, max_increments, line_search, arc_length, preload_loads } =
        &study.analysis
    else {
        return;
    };
    let (nonlinear_geometry, initial_increment, max_increments, line_search) =
        (*nonlinear_geometry, *initial_increment, *max_increments, *line_search);
    let mut next = (nonlinear_geometry, initial_increment, max_increments, line_search);
    let mut next_arc = arc_length.clone();
    let mut next_preload = preload_loads.clone();
    ui.push_id(("fx_fea_nonlinear", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut next.0, "Large Deform.")
                .backing_on_hover_text("Follow the changing shape (large displacements and rotations), not only the starting one");
            ui.checkbox(&mut next.3, "Line Search").backing_on_hover_text("Damp each Newton step when it would overshoot (slower, more robust)");
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Step:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("First load increment, as a share of the full load (smaller steps after a cut-back)");
            let saved_pct = if initial_increment.is_finite() { initial_increment * 100.0 } else { 25.0 };
            if let Some(pct) = deferred_number_edit(drafts, &study.id, "nonlinear:step_pct", saved_pct, ui, |ui, v| {
                let field = unit_number(v, 0.5).range(1.0..=100.0).max_decimals(1).suffix(" %");
                unit_drag_value(ui, field, Some(FeaUnit::Percent), None)
            }) {
                next.1 = (pct / 100.0).clamp(0.01, 1.0);
            }
            ui.label(RichText::new("Max Steps:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Most load increments, cut-backs included");
            if let Some(n) =
                deferred_u32_edit(drafts, &study.id, "nonlinear:max_steps", max_increments, 1..=fx_engine_fea::MAX_NONLINEAR_INCREMENTS, 0.2, ui)
            {
                next.2 = n.clamp(1, fx_engine_fea::MAX_NONLINEAR_INCREMENTS);
            }
        });
        show_arc_length_row(drafts, &study.id, ui, &mut next_arc, preload_loads.is_empty());
        show_preload_row(study, ui, &mut next_preload, arc_length.is_none());
    });
    if next != (nonlinear_geometry, initial_increment, max_increments, line_search) || next_arc != *arc_length || next_preload != *preload_loads {
        let analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: next.0,
            initial_increment: next.1,
            max_increments: next.2,
            line_search: next.3,
            arc_length: next_arc,
            preload_loads: next_preload,
        };
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
    }
    if study.constraints.is_empty() || study.loads.is_empty() {
        hint(ui, "A nonlinear study needs supports and at least one load, applied in increments.");
    }
}

/// The nearest arc-length stop load factor the engine accepts: `(0, 100]` (non-finite: 1).
#[must_use]
pub fn fit_arc_max_load_factor(v: f64) -> f64 {
    if v.is_finite() { v.clamp(MIN_ARC_LOAD_FACTOR, fx_engine_fea::MAX_ARC_LOAD_FACTOR) } else { fx_fea_types::default_arc_max_load_factor() }
}

/// Smallest stop load factor the panel offers an arc-length continuation.
pub const MIN_ARC_LOAD_FACTOR: f64 = 0.01;

/// The Arc-Length (Riks) row: the switch, then (on) the constraint's shape and the stop load
/// factor. Off while a bolt preload sequence is set (`allowed` false).
fn show_arc_length_row(drafts: &mut DragDrafts, study_id: &str, ui: &mut egui::Ui, arc: &mut Option<fx_fea_types::WireArcLength>, allowed: bool) {
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        let mut on = arc.is_some();
        let tip = if allowed {
            "Follow the load past a peak (snap-through, collapse) by stepping along the curve, not the load"
        } else {
            "Not with a bolt preload sequence: clear the preload loads first"
        };
        if ui.add_enabled(allowed || on, egui::Checkbox::new(&mut on, "Arc-Length (Riks)")).backing_on_hover_text(tip).changed() {
            *arc = on.then(fx_fea_types::WireArcLength::default);
        }
        let Some(a) = arc.as_mut() else { return };
        for (spherical, label, tip) in [
            (false, "Cylindrical", "Constrain the step's displacement only (the usual choice)"),
            (true, "Spherical", "Constrain the step's displacement and load together"),
        ] {
            if ui.selectable_label(a.spherical == spherical, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                a.spherical = spherical;
            }
        }
        let tip = "Stop once the load factor reaches this multiple of the full load";
        if let Some(v) = settings_value(
            drafts,
            study_id,
            "arc:max_load_factor",
            ui,
            "Max λ:",
            tip,
            a.max_load_factor,
            0.05,
            MIN_ARC_LOAD_FACTOR..=fx_engine_fea::MAX_ARC_LOAD_FACTOR,
            "",
        ) {
            a.max_load_factor = fit_arc_max_load_factor(v);
        }
    });
}

/// Load names that appear more than once across `loads` (whether mechanical–mechanical or
/// mechanical–thermal), which are ambiguous for bolt preload selection (B2).
#[must_use]
pub fn duplicate_load_names(loads: &[WireLoad]) -> BTreeSet<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for load in loads {
        *counts.entry(load.name()).or_insert(0) += 1;
    }
    counts.into_iter().filter(|&(_, n)| n > 1).map(|(name, _)| name.to_owned()).collect()
}

/// Hover hint shown on ambiguous duplicate preload rows (B2).
pub const DUPLICATE_PRELOAD_HINT: &str = "Rename duplicate load before selecting as preload";

/// The Bolt Preload Sequence row: a chip per mechanical load of the study; the chosen ones ramp
/// to their full value first and hold while the others ramp. Off with arc-length (`allowed`).
/// Duplicate load names (across mechanical or thermal loads) are flagged and disabled for
/// selection until renamed.
fn show_preload_row(study: &FeaStudy, ui: &mut egui::Ui, preload: &mut Vec<String>, allowed: bool) {
    let t = Tokens::get();
    let names: Vec<&str> = study.loads.iter().filter(|l| !l.is_thermal()).map(WireLoad::name).collect();
    let dupes = duplicate_load_names(&study.loads);
    let mut any_dup_shown = false;
    ui.horizontal_wrapped(|ui| {
        let tip = if allowed {
            "Loads tightened first: they ramp up and hold while the service loads ramp to full"
        } else {
            "Not with arc-length (Riks): turn it off first"
        };
        ui.label(RichText::new("Bolt Preload:").size(t.font_small).color(t.text_dim)).backing_on_hover_text(tip);
        if names.is_empty() {
            ui.label(RichText::new("no loads yet").size(t.font_small).color(t.text_dim));
            return;
        }
        for (i, name) in names.iter().enumerate() {
            let is_dup = dupes.contains(*name);
            any_dup_shown |= is_dup;
            let on = preload.iter().any(|n| n == name);
            // Ambiguous duplicate names cannot be newly selected, though an already-selected
            // ambiguous entry can still be clicked to deselect it.
            let enabled = if is_dup { on } else { allowed || on };
            let label = if is_dup {
                RichText::new(format!("{name} (duplicate)")).size(t.font_small).color(t.warning)
            } else {
                RichText::new(*name).size(t.font_small)
            };
            let chip_tip = if is_dup { DUPLICATE_PRELOAD_HINT } else { tip };
            let clicked = ui
                .push_id(("fx_fea_preload_chip", i, *name), |ui| {
                    ui.add_enabled(enabled, egui::Button::selectable(on, label)).backing_on_hover_text(chip_tip).clicked()
                })
                .inner;
            if clicked {
                toggle_preload(preload, name);
            }
        }
    });
    if any_dup_shown {
        ui.add(egui::Label::new(RichText::new(DUPLICATE_PRELOAD_HINT).size(t.font_small).color(t.warning)).wrap());
    }
    if !preload.is_empty() {
        hint(ui, "Preload loads ramp in over the first half of the run, then hold while the service loads ramp to full.");
    }
}

/// Add `name` to the bolt preload sequence, or take it out when it is in.
pub fn toggle_preload(preload: &mut Vec<String>, name: &str) {
    if let Some(i) = preload.iter().position(|n| n == name) {
        preload.remove(i);
    } else {
        preload.push(name.to_owned());
    }
}

/// The thermal settings: a thermal stress study's stress-free reference temperature, and what
/// the study still lacks.
fn show_thermal_settings(drafts: &mut DragDrafts, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    if let WireAnalysisType::ThermalStress { reference_temp_c } = study.analysis {
        ui.push_id(("fx_fea_reference_temp", &study.id), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("T_ref:").size(t.font_small).color(t.text_dim)).backing_on_hover_text(
                    "Stress-free temperature: the part has no thermal stress where it sits at this temperature. A body whose \
                     material sets its own reference temperature uses that one instead",
                );
                let saved = if reference_temp_c.is_finite() { reference_temp_c } else { default_reference_temp_c() };
                if let Some(v) = deferred_number_edit(drafts, &study.id, "thermal:t_ref", saved, ui, |ui, val| {
                    let field = unit_number(val, 0.5).range(-273.15..=10_000.0).suffix(" °C");
                    unit_drag_value(ui, field, Some(FeaUnit::TempC), None)
                }) && v != reference_temp_c
                {
                    let analysis = WireAnalysisType::ThermalStress { reference_temp_c: v };
                    actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
                }
            });
        });
        for line in reference_setting_lines(reference_temp_c, &crate::solve_materials(session, study)) {
            ui.label(RichText::new(line).size(t.font_small).color(t.text_dim));
        }
        if !study.constraints.iter().any(|c| !c.is_thermal()) {
            hint(ui, "Thermal stress needs supports: the temperatures expand the part against them.");
        }
    }
    if !crate::has_heat_sink(study) {
        ui.label(RichText::new("Needs a fixed temperature or convection (somewhere for heat to go).").size(t.font_small).color(t.warning));
    }
}

/// The stress-free temperature each body will use when a material sets its own (`materials`: the
/// bodies' labels and solved-with materials, as [`crate::solve_materials`] gives them), the
/// study's `study_reference_c` being only the fallback; empty when every body follows the study.
#[must_use]
pub fn reference_setting_lines(study_reference_c: f64, materials: &[(String, WireMaterial)]) -> Vec<String> {
    let bodies: Vec<(String, &WireMaterial)> = materials.iter().map(|(label, m)| (label.clone(), m)).collect();
    let refs = fx_engine_fea::report_html::effective_reference_temps(study_reference_c, &[], &bodies);
    if refs.iter().all(|(_, _, source)| *source == fx_engine_fea::report_html::ReferenceSource::Study) {
        return Vec::new();
    }
    refs.iter()
        .map(|(label, value, source)| {
            let who = if refs.len() > 1 { format!(" ({label})") } else { String::new() };
            format!("Stress-free{who}: {} ({})", fmt_temperature(*value as f32), source.label())
        })
        .collect()
}

/// Shortest time span the panel lets a transient thermal study simulate (s).
pub const MIN_TRANSIENT_END_TIME_S: f64 = 1e-3;
/// Lowest first frequency the panel lets a harmonic sweep start at (Hz).
pub const MIN_HARMONIC_HZ: f64 = 1e-3;

/// The nearest transient thermal settings the engine accepts: the span in
/// `[MIN_TRANSIENT_END_TIME_S, MAX_TRANSIENT_END_TIME_S]`, the step in `[span / 1000, span]`, the
/// start temperature in `[-273.15, 10 000]` °C and θ in `[0.5, 1]` (a non-finite value takes the
/// new-study default).
#[must_use]
pub fn fit_transient(end_time_s: f64, dt_s: f64, initial_temp_c: f64, theta: f64) -> WireAnalysisType {
    let or = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let end = or(end_time_s, crate::DEFAULT_TRANSIENT_END_TIME_S).clamp(MIN_TRANSIENT_END_TIME_S, fx_engine_fea::MAX_TRANSIENT_END_TIME_S);
    // The shortest step, nudged up until the step count rounds to at most the limit.
    let mut min_dt = end / fx_engine_fea::MAX_TRANSIENT_STEPS;
    for _ in 0..4 {
        if end / min_dt <= fx_engine_fea::MAX_TRANSIENT_STEPS {
            break;
        }
        min_dt = min_dt.next_up();
    }
    let dt = or(dt_s, crate::DEFAULT_TRANSIENT_DT_S).clamp(min_dt.min(end), end);
    let (lo, hi) = fx_engine_fea::THETA_RANGE;
    WireAnalysisType::TransientThermal {
        end_time_s: end,
        dt_s: dt,
        initial_temp_c: or(initial_temp_c, default_reference_temp_c()).clamp(-273.15, 10_000.0),
        theta: or(theta, fx_fea_types::default_theta()).clamp(lo, hi),
    }
}

/// The nearest harmonic sweep the engine accepts: the start in `[MIN_HARMONIC_HZ, 1e8]` Hz, the
/// stop in `[start, 1e8]`, one point for a single frequency else `2..=200`, and ζ in `[0, 1]` (a
/// non-finite value takes the new-study default).
#[must_use]
pub fn fit_harmonic(start_hz: f64, stop_hz: f64, points: u32, damping_ratio: f64, log_spacing: bool) -> WireAnalysisType {
    let or = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let top = fx_engine_fea::MAX_HARMONIC_HZ;
    let start = or(start_hz, crate::DEFAULT_HARMONIC_START_HZ).clamp(MIN_HARMONIC_HZ, top);
    let stop = or(stop_hz, crate::DEFAULT_HARMONIC_STOP_HZ).clamp(start, top);
    let points = if stop > start { points.clamp(2, fx_engine_fea::MAX_HARMONIC_POINTS) } else { 1 };
    WireAnalysisType::Harmonic {
        start_hz: start,
        stop_hz: stop,
        points,
        damping_ratio: or(damping_ratio, fx_fea_types::default_damping_ratio()).clamp(0.0, 1.0),
        log_spacing,
    }
}

/// A labelled number field (`End:` `600 s`) in the settings rows backed by `drafts`; returns the
/// new value once a drag release or typed edit finishes and it differs from `value`.
#[allow(clippy::too_many_arguments)]
fn settings_value(
    drafts: &mut DragDrafts,
    study_id: &str,
    control_id: &str,
    ui: &mut egui::Ui,
    label: &str,
    tip: &str,
    value: f64,
    speed: f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
) -> Option<f64> {
    let t = Tokens::get();
    if !label.is_empty() {
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim)).backing_on_hover_text(tip);
    }
    let saved = if value.is_finite() { value } else { *range.start() };
    let unit = FeaUnit::from_display(suffix);
    deferred_number_edit(drafts, study_id, control_id, saved, ui, |ui, v| {
        let field = unit_number(v, speed).range(range).suffix(suffix);
        unit_drag_value(ui, field, unit, None)
    })
    .filter(|v| *v != value)
}

/// The transient thermal settings: the time span, the step, the uniform start temperature and
/// θ, then what the study still lacks.
fn show_transient_settings(drafts: &mut DragDrafts, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let WireAnalysisType::TransientThermal { end_time_s, dt_s, initial_temp_c, theta } = study.analysis else {
        return;
    };
    let mut next = (end_time_s, dt_s, initial_temp_c, theta);
    ui.push_id(("fx_fea_transient", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            let top = fx_engine_fea::MAX_TRANSIENT_END_TIME_S;
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "transient:end_s",
                ui,
                "End:",
                "Simulated time span",
                end_time_s,
                1.0,
                MIN_TRANSIENT_END_TIME_S..=top,
                " s",
            ) {
                next.0 = v;
            }
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "transient:dt_s",
                ui,
                "dt:",
                "Fixed time step (at most 1000 steps over the span)",
                dt_s,
                0.1,
                1e-9..=top,
                " s",
            ) {
                next.1 = v;
            }
        });
        ui.horizontal_wrapped(|ui| {
            let tip = "Uniform temperature of the whole part at t = 0";
            if let Some(v) = settings_value(drafts, &study.id, "transient:t0_c", ui, "T₀:", tip, initial_temp_c, 0.5, -273.15..=10_000.0, " °C") {
                next.2 = v;
            }
            let (lo, hi) = fx_engine_fea::THETA_RANGE;
            let tip = "Time integration: 0.5 Crank–Nicolson (more accurate), 1.0 backward Euler (never oscillates)";
            if let Some(v) = settings_value(drafts, &study.id, "transient:theta", ui, "θ:", tip, theta, 0.01, lo..=hi, "") {
                next.3 = v;
            }
        });
    });
    if next != (end_time_s, dt_s, initial_temp_c, theta) {
        let analysis = fit_transient(next.0, next.1, next.2, next.3);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    hint(ui, &transient_steps_text(end_time_s, dt_s));
    if !has_thermal_condition(study) {
        let t = Tokens::get();
        ui.label(
            RichText::new("Needs a temperature, heat or convection condition (nothing heats or cools the part).").size(t.font_small).color(t.warning),
        );
    }
}

/// `60 time steps` for a transient span and step (rounded up, as the worker steps).
#[must_use]
pub fn transient_steps_text(end_time_s: f64, dt_s: f64) -> String {
    let steps = end_time_s / dt_s;
    if !steps.is_finite() || steps <= 0.0 {
        return "—".to_owned();
    }
    let n = (steps - 1e-9).ceil().max(1.0);
    if n == 1.0 { "1 time step".to_owned() } else { format!("{n:.0} time steps") }
}

/// The harmonic sweep settings: start and stop frequency, the number of frequencies, the damping
/// ratio and the spacing, then what the study still lacks.
fn show_harmonic_settings(drafts: &mut DragDrafts, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let WireAnalysisType::Harmonic { start_hz, stop_hz, points, damping_ratio, log_spacing } = study.analysis else {
        return;
    };
    let mut next = (start_hz, stop_hz, points, damping_ratio, log_spacing);
    ui.push_id(("fx_fea_harmonic", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            let top = fx_engine_fea::MAX_HARMONIC_HZ;
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "harmonic:start_hz",
                ui,
                "Start:",
                "First frequency of the sweep",
                start_hz,
                1.0,
                MIN_HARMONIC_HZ..=top,
                " Hz",
            ) {
                next.0 = v;
            }
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "harmonic:stop_hz",
                ui,
                "Stop:",
                "Last frequency of the sweep",
                stop_hz,
                1.0,
                MIN_HARMONIC_HZ..=top,
                " Hz",
            ) {
                next.1 = v;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Points:").size(t.font_small).color(t.text_dim)).backing_on_hover_text("Frequencies solved over the sweep");
            if let Some(n) = deferred_u32_edit(drafts, &study.id, "harmonic:points", points, 1..=fx_engine_fea::MAX_HARMONIC_POINTS, 0.2, ui) {
                next.2 = n;
            }
            let tip = "Damping ratio ζ of every mode (0.02 = 2%, typical for metal parts)";
            if let Some(v) = settings_value(drafts, &study.id, "harmonic:damping", ui, "Damping ζ:", tip, damping_ratio, 0.001, 0.0..=1.0, "") {
                next.3 = v;
            }
            ui.checkbox(&mut next.4, "Log").backing_on_hover_text("Space the frequencies evenly on a logarithmic scale");
        });
    });
    if next != (start_hz, stop_hz, points, damping_ratio, log_spacing) {
        let analysis = fit_harmonic(next.0, next.1, next.2, next.3, next.4);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    if !study.loads.iter().any(|l| !l.is_thermal()) {
        ui.label(RichText::new("Needs a mechanical load: it drives the vibration at every frequency.").size(t.font_small).color(t.warning));
    }
    if study.constraints.iter().all(|c| c.is_thermal()) {
        hint(ui, "No supports: the free part vibrates about its centre of mass.");
    }
    if !crate::solve_density(session, study).is_some_and(|d| d.is_finite() && d > 0.0) {
        ui.label(RichText::new("The material has no density: set one to compute the inertia.").size(t.font_small).color(t.warning));
    }
}

/// The floor (up) directions the drop test's chips offer, by label; any other is Custom.
pub const FLOOR_NORMAL_PRESETS: [(&str, [f64; 3]); 3] = [("+Z", [0.0, 0.0, 1.0]), ("+Y", [0.0, 1.0, 0.0]), ("+X", [1.0, 0.0, 0.0])];
/// The floor normal Custom starts from: tilted 45° about X, for a corner-first drop.
pub const CUSTOM_FLOOR_NORMAL: [f64; 3] = [0.0, 1.0, 1.0];
/// Highest drop the panel offers (m).
pub const MAX_PANEL_DROP_HEIGHT_M: f64 = 100.0;
/// Largest floor clearance the panel offers (mm).
pub const MAX_PANEL_FLOOR_CLEARANCE_MM: f64 = 1000.0;
/// Shortest simulated drop span the panel offers (ms).
pub const MIN_PANEL_DROP_DURATION_MS: f64 = 0.01;

/// Largest initial velocity component the drop test panel offers (m/s).
pub const MAX_PANEL_DROP_VELOCITY_M_S: f64 = 1000.0;
/// Standard gravity used when converting a drop height to an equivalent default launch speed (m/s²).
const STANDARD_GRAVITY_M_S2: f64 = 9.80665;

/// The drop test settings brought to the nearest values the engine accepts (a non-finite value
/// takes the new-study default; a zero normal is `+Z`). The time-step fraction is kept from
/// `current` (fitted the same way).
#[must_use]
pub fn fit_drop(current: &WireAnalysisType, next: DropEdit) -> WireAnalysisType {
    let or = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let dt_scale = match current {
        WireAnalysisType::DropTest { dt_scale, .. } => *dt_scale,
        _ => fx_fea_types::default_drop_dt_scale(),
    };
    let mut velocity =
        next.initial_velocity_m_s.map(|v| if v.is_finite() { v.clamp(-MAX_PANEL_DROP_VELOCITY_M_S, MAX_PANEL_DROP_VELOCITY_M_S) } else { 0.0 });
    let normal = next.floor_normal.map(|v| if v.is_finite() { v.clamp(-1e6, 1e6) } else { 0.0 });
    let normal = if normal.iter().all(|v| *v == 0.0) { fx_fea_types::default_floor_normal() } else { normal };
    let mut height = or(next.drop_height_m, fx_fea_types::default_drop_height_m()).clamp(0.0, MAX_PANEL_DROP_HEIGHT_M);
    match next.velocity_mode {
        WireDropVelocityMode::AddToDropHeight => {
            if height == 0.0 && velocity.iter().all(|v| *v == 0.0) {
                // Nothing would move: the engine needs a height or a start velocity.
                height = fx_fea_types::default_drop_height_m();
            }
        }
        WireDropVelocityMode::ReplaceDropHeight => {
            if velocity.iter().all(|v| *v == 0.0) {
                // In Replace mode, drop height is ignored: seed a non-zero launch velocity
                // matching the current drop height (or 1 m/s) downward along `-floor_normal`.
                let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
                let speed = if height > 0.0 { (2.0 * STANDARD_GRAVITY_M_S2 * height).sqrt() } else { 1.0 };
                if len > 0.0 && len.is_finite() {
                    velocity = [-normal[0] / len * speed, -normal[1] / len * speed, -normal[2] / len * speed];
                } else {
                    velocity = [0.0, 0.0, -speed];
                }
            }
        }
    }
    let (f_lo, f_hi) = fx_engine_fea::DROP_FRICTION_RANGE;
    let (n_lo, n_hi) = fx_engine_fea::DROP_FRAMES_RANGE;
    let (dt_lo, dt_hi) = fx_engine_fea::DROP_DT_SCALE_RANGE;
    let dt_scale = if dt_scale.is_finite() && dt_scale > dt_lo && dt_scale <= dt_hi { dt_scale } else { fx_fea_types::default_drop_dt_scale() };
    WireAnalysisType::DropTest {
        drop_height_m: height,
        initial_velocity_m_s: velocity,
        // Always explicit: the panel never leaves a study to the older no-mode rule.
        velocity_mode: Some(next.velocity_mode),
        floor_normal: normal,
        floor_offset_m: or(next.floor_offset_m, fx_fea_types::default_floor_offset_m()).clamp(0.0, MAX_PANEL_FLOOR_CLEARANCE_MM * 1e-3),
        floor_friction: or(next.floor_friction, fx_fea_types::default_floor_friction()).clamp(f_lo, f_hi),
        duration_s: or(next.duration_s, fx_fea_types::default_drop_duration_s())
            .clamp(MIN_PANEL_DROP_DURATION_MS * 1e-3, fx_engine_fea::MAX_DROP_DURATION_S),
        frames: next.frames.clamp(n_lo, n_hi),
        dt_scale,
        nonlinear_geometry: next.nonlinear_geometry,
    }
}

/// The drop test settings the panel edits (see [`fit_drop`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropEdit {
    pub drop_height_m: f64,
    pub initial_velocity_m_s: [f64; 3],
    pub velocity_mode: WireDropVelocityMode,
    pub floor_normal: [f64; 3],
    pub floor_offset_m: f64,
    pub floor_friction: f64,
    pub duration_s: f64,
    pub frames: u32,
    pub nonlinear_geometry: bool,
}

/// The floor normal preset `normal` is (its label), else `None` (Custom).
#[must_use]
pub fn floor_normal_preset(normal: [f64; 3]) -> Option<&'static str> {
    FLOOR_NORMAL_PRESETS.iter().find(|(_, n)| *n == normal).map(|(label, _)| *label)
}

/// The drop test settings: velocity mode (`Add to drop height` vs `Replace drop height`), active
/// height/velocity inputs, the floor's up direction, clearance, friction, span, frames, and
/// large deformation.
fn show_drop_settings(drafts: &mut DragDrafts, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let WireAnalysisType::DropTest {
        drop_height_m,
        initial_velocity_m_s,
        velocity_mode,
        floor_normal,
        floor_offset_m,
        floor_friction,
        duration_s,
        frames,
        nonlinear_geometry,
        ..
    } = study.analysis
    else {
        return;
    };
    // A study saved before the mode existed shows the mode it runs with.
    let velocity_mode = WireDropVelocityMode::resolve(velocity_mode, initial_velocity_m_s);
    let now = DropEdit {
        drop_height_m,
        initial_velocity_m_s,
        velocity_mode,
        floor_normal,
        floor_offset_m,
        floor_friction,
        duration_s,
        frames,
        nonlinear_geometry,
    };
    let mut next = now;
    ui.push_id(("fx_fea_drop", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Velocity Mode:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("How initial velocity combines with Drop Height");
            for (mode, label, tip) in [
                (
                    WireDropVelocityMode::AddToDropHeight,
                    "Add to drop height",
                    "Start with free-fall speed from Drop Height plus any extra velocity vector",
                ),
                (WireDropVelocityMode::ReplaceDropHeight, "Replace drop height", "Use Launch Velocity directly and ignore Drop Height"),
            ] {
                if ui.selectable_label(velocity_mode == mode, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    next.velocity_mode = mode;
                }
            }
        });
        match velocity_mode {
            WireDropVelocityMode::AddToDropHeight => {
                ui.horizontal_wrapped(|ui| {
                    let tip = "Free-fall height of the part's lowest point above the floor";
                    if let Some(v) = settings_value(
                        drafts,
                        &study.id,
                        "drop:height_m",
                        ui,
                        "Drop Height:",
                        tip,
                        drop_height_m,
                        0.01,
                        0.0..=MAX_PANEL_DROP_HEIGHT_M,
                        " m",
                    ) {
                        next.drop_height_m = v;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Extra Velocity (m/s):").size(t.font_small).color(t.text_dim))
                        .backing_on_hover_text("Optional velocity vector added on top of the drop-height fall speed (model axes)");
                    for (k, (axis, ctrl)) in [("Vx:", "drop:vel_x"), ("Vy:", "drop:vel_y"), ("Vz:", "drop:vel_z")].iter().enumerate() {
                        let val = initial_velocity_m_s.get(k).copied().unwrap_or(0.0);
                        if let Some(v) = settings_value(
                            drafts,
                            &study.id,
                            ctrl,
                            ui,
                            axis,
                            "Extra velocity component added to free-fall speed (m/s)",
                            val,
                            0.05,
                            -MAX_PANEL_DROP_VELOCITY_M_S..=MAX_PANEL_DROP_VELOCITY_M_S,
                            "",
                        ) && let Some(slot) = next.initial_velocity_m_s.get_mut(k)
                        {
                            *slot = v;
                        }
                    }
                });
            }
            WireDropVelocityMode::ReplaceDropHeight => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Launch Velocity (m/s):").size(t.font_small).color(t.text_dim))
                        .backing_on_hover_text("Direct initial velocity vector replacing Drop Height (model axes)");
                    for (k, (axis, ctrl)) in [("Vx:", "drop:vel_x"), ("Vy:", "drop:vel_y"), ("Vz:", "drop:vel_z")].iter().enumerate() {
                        let val = initial_velocity_m_s.get(k).copied().unwrap_or(0.0);
                        if let Some(v) = settings_value(
                            drafts,
                            &study.id,
                            ctrl,
                            ui,
                            axis,
                            "Direct launch velocity component (m/s)",
                            val,
                            0.05,
                            -MAX_PANEL_DROP_VELOCITY_M_S..=MAX_PANEL_DROP_VELOCITY_M_S,
                            "",
                        ) && let Some(slot) = next.initial_velocity_m_s.get_mut(k)
                        {
                            *slot = v;
                        }
                    }
                });
                hint(ui, "Drop height is ignored when replacing drop height with Launch Velocity.");
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Floor Normal:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("The floor's up direction: the part falls against it (model axes)");
            let preset = floor_normal_preset(floor_normal);
            for (label, n) in FLOOR_NORMAL_PRESETS {
                if ui.selectable_label(preset == Some(label), RichText::new(label).size(t.font_small)).clicked() {
                    next.floor_normal = n;
                }
            }
            let tip = "Any up direction, for an edge- or corner-first drop";
            if ui.selectable_label(preset.is_none(), RichText::new("Custom").size(t.font_small)).backing_on_hover_text(tip).clicked()
                && preset.is_some()
            {
                next.floor_normal = CUSTOM_FLOOR_NORMAL;
            }
        });
        if floor_normal_preset(floor_normal).is_none() {
            ui.horizontal_wrapped(|ui| {
                for (k, (axis, ctrl)) in [("X:", "drop:normal_x"), ("Y:", "drop:normal_y"), ("Z:", "drop:normal_z")].iter().enumerate() {
                    let tip = "Component of the floor's up direction (the length does not matter)";
                    let value = floor_normal.get(k).copied().unwrap_or(0.0);
                    if let Some(v) = settings_value(drafts, &study.id, ctrl, ui, axis, tip, value, 0.01, -1.0..=1.0, "")
                        && let Some(slot) = next.floor_normal.get_mut(k)
                    {
                        *slot = v;
                    }
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            let tip = "Gap between the part and the floor when the simulation starts (just before impact)";
            let mm = floor_offset_m * 1e3;
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "drop:clearance_mm",
                ui,
                "Floor Clearance:",
                tip,
                mm,
                0.05,
                0.0..=MAX_PANEL_FLOOR_CLEARANCE_MM,
                " mm",
            ) {
                next.floor_offset_m = v * 1e-3;
            }
            let (lo, hi) = fx_engine_fea::DROP_FRICTION_RANGE;
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "drop:friction",
                ui,
                "Friction μ:",
                "Coulomb friction between the part and the floor",
                floor_friction,
                0.01,
                lo..=hi,
                "",
            ) {
                next.floor_friction = v;
            }
        });
        ui.horizontal_wrapped(|ui| {
            let top_ms = fx_engine_fea::MAX_DROP_DURATION_S * 1e3;
            let tip = "Simulated time from the start of contact (a few milliseconds covers the impact)";
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "drop:duration_ms",
                ui,
                "Duration:",
                tip,
                duration_s * 1e3,
                0.05,
                MIN_PANEL_DROP_DURATION_MS..=top_ms,
                " ms",
            ) {
                next.duration_s = v * 1e-3;
            }
            ui.label(RichText::new("Output Frames:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Moments saved over the span (the time scrubber's steps)");
            let (lo, hi) = fx_engine_fea::DROP_FRAMES_RANGE;
            if let Some(n) = deferred_u32_edit(drafts, &study.id, "drop:frames", frames, lo..=hi, 0.2, ui) {
                next.frames = n;
            }
        });
        ui.checkbox(&mut next.nonlinear_geometry, "Nonlinear Geometry")
            .backing_on_hover_text("Follow large displacements and rotations (off: small deformation, faster)");
    });
    if next != now {
        let analysis = fit_drop(&study.analysis, next);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    hint(ui, "No supports or loads needed: the part falls freely and the floor stops it.");
    if study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some()) {
        ui.label(RichText::new("A drop test needs solid bodies: turn the shell idealization off.").size(t.font_small).color(t.warning));
    }
    if !crate::solve_density(session, study).is_some_and(|d| d.is_finite() && d > 0.0) {
        ui.label(RichText::new("The material has no density: set one to give the part its mass.").size(t.font_small).color(t.warning));
    }
}

/// Fluid presets for a CFD study: a label, a tip and `[density kg/m³, viscosity Pa·s,
/// conductivity W/(m·K), specific heat J/(kg·K)]`.
pub const FLUID_PRESETS: [(&str, &str, [f64; 4]); 2] = [
    ("Air 20°C", "Dry air at 20 °C and 1 atm", [1.204, 1.825e-5, 0.0257, 1007.0]),
    ("Water 20°C", "Liquid water at 20 °C", [998.2, 1.002e-3, 0.598, 4182.0]),
];
/// Slowest inlet speed the panel offers (m/s); the engine needs a positive one.
pub const MIN_PANEL_INLET_VELOCITY_M_S: f64 = 0.001;
/// The cell size a CFD study starts from when Auto is switched off (mm).
pub const DEFAULT_PANEL_CFD_CELL_MM: f64 = 5.0;
/// Largest grid cell the panel offers (mm).
pub const MAX_PANEL_CFD_CELL_MM: f64 = 1000.0;
/// Smallest grid cell the panel offers when not Auto (mm).
pub const MIN_PANEL_CFD_CELL_MM: f64 = 0.01;
/// Upper limits of the fluid properties the panel offers: density, viscosity, conductivity and
/// specific heat (the same order as [`FLUID_PRESETS`]).
pub const MAX_PANEL_FLUID: [f64; 4] = [1e5, 1e3, 1e4, 1e6];
/// Smallest fluid property the panel offers (each must be positive).
pub const MIN_PANEL_FLUID: f64 = 1e-9;
/// Largest solid heat power the panel offers (W).
pub const MAX_PANEL_HEAT_POWER_W: f64 = 1e9;

/// The CFD settings the panel edits (see [`fit_cfd`]).
#[derive(Debug, Clone, PartialEq)]
pub struct CfdEdit {
    pub mode: WireFlowMode,
    pub flow_axis: WireFlowAxis,
    pub inlet_velocity_m_s: f64,
    pub outlet_pressure_pa: f64,
    /// `[density, viscosity, conductivity, specific heat]`, as in [`FLUID_PRESETS`].
    pub fluid: [f64; 4],
    /// `0` picks a cell size automatically.
    pub cell_size_m: f64,
    pub max_steps: u32,
    pub thermal_coupling: bool,
    pub inlet_temp_c: f64,
    pub solid_heat_power_w: f64,
    pub turbulence: bool,
    /// Internal flow's inlet openings (face names); empty: the flow axis's upstream end.
    pub inlet_faces: Vec<String>,
    /// Internal flow's outlet openings (face names); empty: the flow axis's downstream end.
    pub outlet_faces: Vec<String>,
    /// The inlet openings as body-qualified references (a multi-body study's picks); when set
    /// they replace [`Self::inlet_faces`], which only name faces on the first body.
    pub inlet_face_refs: Vec<WireFaceRef>,
    /// The outlet openings as body-qualified references (see [`Self::inlet_face_refs`]).
    pub outlet_face_refs: Vec<WireFaceRef>,
}

impl CfdEdit {
    /// The editable settings of a CFD `analysis` (`None` for another kind).
    #[must_use]
    pub fn of(analysis: &WireAnalysisType) -> Option<Self> {
        let WireAnalysisType::CfdFlow {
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
            ref inlet_faces,
            ref outlet_faces,
            ref inlet_face_refs,
            ref outlet_face_refs,
        } = *analysis
        else {
            return None;
        };
        Some(Self {
            mode,
            flow_axis,
            inlet_velocity_m_s,
            outlet_pressure_pa,
            fluid: [fluid_density_kg_m3, fluid_viscosity_pa_s, fluid_conductivity_w_m_k, fluid_specific_heat_j_kg_k],
            cell_size_m,
            max_steps,
            thermal_coupling,
            inlet_temp_c,
            solid_heat_power_w,
            turbulence,
            inlet_faces: inlet_faces.clone(),
            outlet_faces: outlet_faces.clone(),
            inlet_face_refs: inlet_face_refs.clone(),
            outlet_face_refs: outlet_face_refs.clone(),
        })
    }
}

/// CFD inlet and outlet faces the engine accepts for `mode`: none for an external wind tunnel;
/// for internal flow each list without blanks or repeats, at most
/// [`fx_fea_types::MAX_FACES_PER_ITEM`] long, and an outlet that is also an inlet dropped (the
/// inlet keeps it).
#[must_use]
pub fn fit_cfd_ports(mode: WireFlowMode, inlet: &[String], outlet: &[String]) -> (Vec<String>, Vec<String>) {
    if mode == WireFlowMode::External {
        return (Vec::new(), Vec::new());
    }
    let tidy = |faces: &[String], taken: &[String]| {
        let mut out: Vec<String> = Vec::new();
        for f in faces {
            let f = f.trim();
            if !f.is_empty() && !out.iter().any(|o| o == f) && !taken.iter().any(|o| o == f) && out.len() < fx_fea_types::MAX_FACES_PER_ITEM {
                out.push(f.to_owned());
            }
        }
        out
    };
    let inlet = tidy(inlet, &[]);
    let outlet = tidy(outlet, &inlet);
    (inlet, outlet)
}

/// [`fit_cfd_ports`] for body-qualified port references: none for an external wind tunnel; for
/// internal flow each list without blank faces or repeats, at most
/// [`fx_fea_types::MAX_FACES_PER_ITEM`] long, and an outlet reference that is also an inlet one
/// dropped (the inlet keeps it).
#[must_use]
pub fn fit_cfd_port_refs(mode: WireFlowMode, inlet: &[WireFaceRef], outlet: &[WireFaceRef]) -> (Vec<WireFaceRef>, Vec<WireFaceRef>) {
    if mode == WireFlowMode::External {
        return (Vec::new(), Vec::new());
    }
    let tidy = |refs: &[WireFaceRef], taken: &[WireFaceRef]| {
        let mut out: Vec<WireFaceRef> = Vec::new();
        for r in refs {
            let r = WireFaceRef { body: r.body, face: r.face.trim().to_owned() };
            if !r.face.is_empty() && !out.contains(&r) && !taken.contains(&r) && out.len() < fx_fea_types::MAX_FACES_PER_ITEM {
                out.push(r);
            }
        }
        out
    };
    let inlet = tidy(inlet, &[]);
    let outlet = tidy(outlet, &inlet);
    (inlet, outlet)
}

/// The CFD analysis of `next`, every value brought to the nearest one the engine accepts: the
/// inlet speed into `[0.001, 200]` m/s, the outlet pressure into `±1e7` Pa, each fluid property
/// positive (a non-finite or non-positive one takes air's), the cell size `0` (Auto) or up to
/// 1 m, the steps into the engine's range, the inlet temperature into `[-273.15, 5000]` °C and
/// the heat power into `[0, 1e9]` W. A non-finite value takes the new-study default.
#[must_use]
pub fn fit_cfd(next: CfdEdit) -> WireAnalysisType {
    let or = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let (inlet_face_refs, outlet_face_refs) = fit_cfd_port_refs(next.mode, &next.inlet_face_refs, &next.outlet_face_refs);
    let (inlet_faces, outlet_faces) = fit_cfd_ports(next.mode, &next.inlet_faces, &next.outlet_faces);
    // A port bound by references names their faces (the same name may sit on two bodies).
    let named = |refs: &[WireFaceRef], names: Vec<String>| if refs.is_empty() { names } else { refs.iter().map(|r| r.face.clone()).collect() };
    let (inlet_faces, outlet_faces) = (named(&inlet_face_refs, inlet_faces), named(&outlet_face_refs, outlet_faces));
    let air = FLUID_PRESETS[0].2;
    let fluid: [f64; 4] = std::array::from_fn(|k| match (next.fluid.get(k), air.get(k), MAX_PANEL_FLUID.get(k)) {
        (Some(&v), _, Some(&hi)) if v.is_finite() && v > 0.0 => v.clamp(MIN_PANEL_FLUID, hi),
        (_, Some(&d), _) => d,
        _ => 1.0,
    });
    let cell = or(next.cell_size_m, 0.0);
    let cell = if cell <= 0.0 { 0.0 } else { cell.clamp(MIN_PANEL_CFD_CELL_MM * 1e-3, MAX_PANEL_CFD_CELL_MM * 1e-3) };
    let (s_lo, s_hi) = fx_engine_fea::CFD_STEPS_RANGE;
    let power = or(next.solid_heat_power_w, 0.0).clamp(0.0, MAX_PANEL_HEAT_POWER_W);
    let [fluid_density_kg_m3, fluid_viscosity_pa_s, fluid_conductivity_w_m_k, fluid_specific_heat_j_kg_k] = fluid;
    WireAnalysisType::CfdFlow {
        mode: next.mode,
        flow_axis: next.flow_axis,
        inlet_velocity_m_s: or(next.inlet_velocity_m_s, fx_fea_types::default_cfd_inlet_velocity())
            .clamp(MIN_PANEL_INLET_VELOCITY_M_S, fx_engine_fea::MAX_CFD_INLET_VELOCITY_M_S),
        outlet_pressure_pa: or(next.outlet_pressure_pa, 0.0)
            .clamp(-fx_engine_fea::MAX_CFD_OUTLET_PRESSURE_PA, fx_engine_fea::MAX_CFD_OUTLET_PRESSURE_PA),
        fluid_density_kg_m3,
        fluid_viscosity_pa_s,
        fluid_conductivity_w_m_k,
        fluid_specific_heat_j_kg_k,
        cell_size_m: cell,
        max_steps: next.max_steps.clamp(s_lo, s_hi),
        thermal_coupling: next.thermal_coupling,
        inlet_temp_c: or(next.inlet_temp_c, fx_fea_types::default_cfd_inlet_temp_c())
            .clamp(fx_engine_fea::MIN_TEMPERATURE_C, fx_engine_fea::MAX_CFD_INLET_TEMP_C),
        solid_heat_power_w: power,
        turbulence: next.turbulence,
        inlet_faces,
        outlet_faces,
        inlet_face_refs,
        outlet_face_refs,
    }
}

/// The fluid preset `fluid` is (its label), else `None` (Custom). Conductivity and specific heat
/// count only with thermal coupling (`thermal`), as only it uses them.
#[must_use]
pub fn fluid_preset(fluid: [f64; 4], thermal: bool) -> Option<&'static str> {
    let used = if thermal { 4 } else { 2 };
    FLUID_PRESETS.iter().find(|(_, _, p)| p.iter().zip(fluid.iter()).take(used).all(|(a, b)| a == b)).map(|(label, _, _)| *label)
}

/// The flow mode's chip label and tip.
#[must_use]
pub fn flow_mode_text(mode: WireFlowMode) -> (&'static str, &'static str) {
    match mode {
        WireFlowMode::External => ("External Wind Tunnel", "Calculate the forces as fluid flows around a stationary part."),
        WireFlowMode::Internal => ("Internal Duct", "Calculate the pressure drop as fluid flows through the part."),
    }
}

/// Bind `next`'s inlet (`inlet`) or outlet openings to `picks`: the face names and, in a
/// multi-body study, the body-qualified references the worker resolves on the right body.
pub fn set_cfd_port(next: &mut CfdEdit, inlet: bool, picks: &Picks) {
    if inlet {
        picks.apply(&mut next.inlet_faces, &mut next.inlet_face_refs);
    } else {
        picks.apply(&mut next.outlet_faces, &mut next.outlet_face_refs);
    }
}

/// The CFD settings: flow mode and direction, the fluid (presets or custom properties), the
/// inlet speed and outlet pressure, the grid cell (Auto or a size), the step limit, the
/// turbulence model and conjugate heat transfer (inlet temperature and solid heat power).
fn show_cfd_settings(
    drafts: &mut DragDrafts,
    session: &Session,
    study: &FeaStudy,
    picks: &Picks,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    let Some(now) = CfdEdit::of(&study.analysis) else { return };
    let mut next = now.clone();
    ui.push_id(("fx_fea_cfd", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Flow:").size(t.font_small).color(t.text_dim));
            for mode in [WireFlowMode::External, WireFlowMode::Internal] {
                let (label, tip) = flow_mode_text(mode);
                if ui.selectable_label(now.mode == mode, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    next.mode = mode;
                }
            }
        });
        if now.mode == WireFlowMode::Internal {
            let ports: [(&str, &str, &Vec<String>, &Vec<WireFaceRef>, bool); 2] = [
                (
                    "Inlet Faces:",
                    "The openings the fluid enters through (empty: the flow direction's upstream end)",
                    &now.inlet_faces,
                    &now.inlet_face_refs,
                    true,
                ),
                (
                    "Outlet Faces:",
                    "The openings the fluid leaves through (empty: the flow direction's downstream end)",
                    &now.outlet_faces,
                    &now.outlet_face_refs,
                    false,
                ),
            ];
            for (label, tip, faces, refs, inlet) in ports {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(label).size(t.font_small).color(t.text_dim)).backing_on_hover_text(tip);
                    let empty = faces.is_empty() && refs.is_empty();
                    let shown = if empty { "Auto".to_owned() } else { faces_text(faces, refs, &picks.labels) };
                    ui.label(RichText::new(shown).size(t.font_small).color(t.text));
                    let pick = format!("Use picked faces ({})", picks.len());
                    if ui.add_enabled(!picks.is_empty(), egui::Button::new(pick).small()).backing_on_hover_text(tip).clicked() {
                        set_cfd_port(&mut next, inlet, picks);
                    }
                    if !empty && ui.small_button("Clear").backing_on_hover_text("Go back to the flow direction's end").clicked() {
                        set_cfd_port(&mut next, inlet, &Picks::default());
                    }
                });
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Direction:").size(t.font_small).color(t.text_dim)).backing_on_hover_text("Flow direction in model coordinates");
            for axis in WireFlowAxis::ALL {
                if ui.selectable_label(now.flow_axis == axis, RichText::new(axis.label()).size(t.font_small)).clicked() {
                    next.flow_axis = axis;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Fluid:").size(t.font_small).color(t.text_dim));
            let preset = fluid_preset(now.fluid, now.thermal_coupling);
            for (label, tip, props) in FLUID_PRESETS {
                if ui.selectable_label(preset == Some(label), RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    next.fluid = props;
                }
            }
            let tip = "Type the fluid's own properties below";
            let _ = ui.selectable_label(preset.is_none(), RichText::new("Custom").size(t.font_small)).backing_on_hover_text(tip);
        });
        if now.mode == WireFlowMode::External && fluid_preset(now.fluid, now.thermal_coupling) == Some(FLUID_PRESETS[1].0) {
            hint(ui, "Water covers the whole part. This study excludes waves, buoyancy and cavitation.");
        }
        ui.horizontal_wrapped(|ui| {
            let [rho, mu, k, cp] = now.fluid;
            if let Some(v) =
                settings_value(drafts, &study.id, "cfd:rho", ui, "ρ:", "Fluid density", rho, 0.01, MIN_PANEL_FLUID..=MAX_PANEL_FLUID[0], " kg/m³")
            {
                next.fluid[0] = v;
            }
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "cfd:mu",
                ui,
                "μ:",
                "Fluid dynamic viscosity",
                mu,
                1e-6,
                MIN_PANEL_FLUID..=MAX_PANEL_FLUID[1],
                " Pa·s",
            ) {
                next.fluid[1] = v;
            }
            if now.thermal_coupling {
                if let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "cfd:k",
                    ui,
                    "k:",
                    "Fluid thermal conductivity",
                    k,
                    0.001,
                    MIN_PANEL_FLUID..=MAX_PANEL_FLUID[2],
                    " W/(m·K)",
                ) {
                    next.fluid[2] = v;
                }
                if let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "cfd:cp",
                    ui,
                    "c_p:",
                    "Fluid specific heat",
                    cp,
                    1.0,
                    MIN_PANEL_FLUID..=MAX_PANEL_FLUID[3],
                    " J/(kg·K)",
                ) {
                    next.fluid[3] = v;
                }
            }
        });
        // Keep each boundary value with its label, even at full input precision.
        ui.horizontal(|ui| {
            let top = fx_engine_fea::MAX_CFD_INLET_VELOCITY_M_S;
            let tip = "Uniform speed of the incoming fluid";
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "cfd:inlet_vel",
                ui,
                "Inlet:",
                tip,
                now.inlet_velocity_m_s,
                0.05,
                MIN_PANEL_INLET_VELOCITY_M_S..=top,
                " m/s",
            ) {
                next.inlet_velocity_m_s = v;
            }
        });
        ui.horizontal(|ui| {
            let p = fx_engine_fea::MAX_CFD_OUTLET_PRESSURE_PA;
            let tip = "Gauge pressure held at the outlet (0 is ambient)";
            if let Some(v) = settings_value(drafts, &study.id, "cfd:outlet_p", ui, "Outlet:", tip, now.outlet_pressure_pa, 1.0, -p..=p, " Pa") {
                next.outlet_pressure_pa = v;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Cell:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Grid cell size: smaller resolves the flow better and takes longer");
            let mut auto = now.cell_size_m <= 0.0;
            if ui.checkbox(&mut auto, "Auto").backing_on_hover_text("Pick a cell size from the part's or the passage's size").changed() {
                next.cell_size_m = if auto { 0.0 } else { DEFAULT_PANEL_CFD_CELL_MM * 1e-3 };
            }
            if !auto
                && let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "cfd:cell_mm",
                    ui,
                    "",
                    "Grid cell size",
                    now.cell_size_m * 1e3,
                    0.1,
                    MIN_PANEL_CFD_CELL_MM..=MAX_PANEL_CFD_CELL_MM,
                    " mm",
                )
            {
                next.cell_size_m = v * 1e-3;
            }
            ui.label(RichText::new("Max Steps:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Maximum steps allowed for the flow or its time averages to converge.");
            let (lo, hi) = fx_engine_fea::CFD_STEPS_RANGE;
            if let Some(n) = deferred_u32_edit(drafts, &study.id, "cfd:max_steps", now.max_steps, lo..=hi, 10.0, ui) {
                next.max_steps = n;
            }
        });
        ui.checkbox(&mut next.turbulence, "Turbulence (Smagorinsky)").backing_on_hover_text(
            "Request the Smagorinsky model. The wind tunnel can also enable it automatically for fast flow. Internal \
                ducts use laminar flow only.",
        );
        ui.checkbox(&mut next.thermal_coupling, "Conjugate Heat Transfer")
            .backing_on_hover_text("Calculate heat carried by the fluid and conducted through the part.");
        if now.thermal_coupling {
            ui.horizontal_wrapped(|ui| {
                let tip = "Temperature of the incoming fluid";
                let top = fx_engine_fea::MAX_CFD_INLET_TEMP_C;
                if let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "cfd:inlet_temp",
                    ui,
                    "Inlet T:",
                    tip,
                    now.inlet_temp_c,
                    0.5,
                    fx_engine_fea::MIN_TEMPERATURE_C..=top,
                    " °C",
                ) {
                    next.inlet_temp_c = v;
                }
                let tip = "Heat generated evenly through the part (electronics, a motor)";
                if let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "cfd:heat_power",
                    ui,
                    "Heat Power:",
                    tip,
                    now.solid_heat_power_w,
                    0.1,
                    0.0..=MAX_PANEL_HEAT_POWER_W,
                    " W",
                ) {
                    next.solid_heat_power_w = v;
                }
            });
        }
    });
    if next != now {
        let analysis = fit_cfd(next);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    hint(ui, "No supports or loads needed: the inlet, the outlet and the part's walls bound the flow.");
    if study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some()) {
        ui.label(RichText::new("A CFD study needs a solid body: turn the shell idealization off.").size(t.font_small).color(t.warning));
    }
    if now.thermal_coupling {
        let cad = crate::single_body_cad_material(session, study);
        let solved = fx_engine_fea::solved_material(study, cad).0;
        if !solved.conductivity_w_m_k.is_some_and(|k| k.is_finite() && k > 0.0) {
            let text = "The material has no thermal conductivity: set one to conduct heat through the part.";
            ui.label(RichText::new(text).size(t.font_small).color(t.warning));
        }
    }
}

/// Input PSD presets: a label, a tip and the breakpoints `[Hz, g²/Hz]`.
pub const PSD_PRESETS: &[(&str, &str, &[[f64; 2]])] = &[
    ("Flat 0.01", "Flat 0.01 g²/Hz from 20 to 2000 Hz (4.4 g RMS)", &crate::DEFAULT_PSD_TABLE),
    (
        "NAVMAT P-9492",
        "Navy screening profile: +3 dB/oct to 80 Hz, 0.04 g²/Hz to 350 Hz, −3 dB/oct to 2000 Hz (6.1 g RMS)",
        &[[20.0, 0.01], [80.0, 0.04], [350.0, 0.04], [2000.0, 0.007]],
    ),
    (
        "MIL-STD-810",
        "Minimum integrity profile: 0.04 g²/Hz from 20 to 1000 Hz, −6 dB/oct to 2000 Hz (7.7 g RMS)",
        &[[20.0, 0.04], [1000.0, 0.04], [2000.0, 0.01]],
    ),
];
/// Highest PSD breakpoint frequency the panel offers (Hz).
pub const MAX_PANEL_PSD_HZ: f64 = 1e5;
/// Highest PSD level the panel offers (g²/Hz).
pub const MAX_PANEL_PSD_LEVEL: f64 = 1e4;
/// The base directions the PSD chips offer, by label.
pub const PSD_DIRECTION_PRESETS: [(&str, [f64; 3]); 3] = [("Z", [0.0, 0.0, 1.0]), ("Y", [0.0, 1.0, 0.0]), ("X", [1.0, 0.0, 0.0])];

/// The PSD breakpoints the engine accepts from the edited `rows`: each frequency and level
/// clamped into the panel's range (non-finite to 0), sorted by frequency with repeated
/// frequencies kept once (the first), at most the engine's limit of rows. `None` when fewer
/// than two rows remain or every level is zero (the engine refuses both).
#[must_use]
pub fn fit_psd_table(rows: &[[f64; 2]]) -> Option<Vec<[f64; 2]>> {
    let fit = |v: f64, hi: f64| if v.is_finite() { v.clamp(0.0, hi) } else { 0.0 };
    let mut out: Vec<[f64; 2]> = rows.iter().map(|[f, l]| [fit(*f, MAX_PANEL_PSD_HZ), fit(*l, MAX_PANEL_PSD_LEVEL)]).collect();
    out.sort_by(|a, b| a[0].total_cmp(&b[0]));
    out.dedup_by(|later, earlier| later[0] == earlier[0]);
    let (lo, hi) = fx_engine_fea::PSD_POINTS_RANGE;
    out.truncate(hi);
    (out.len() >= lo && out.iter().any(|[_, l]| *l > 0.0)).then_some(out)
}

/// The breakpoint Add Row appends after `table`: an octave above the last frequency (100 Hz for
/// an empty or zero table), at the last level.
#[must_use]
pub fn next_psd_row(table: &[[f64; 2]]) -> [f64; 2] {
    match table.last() {
        Some([f, l]) if f.is_finite() && *f > 0.0 => [(f * 2.0).min(MAX_PANEL_PSD_HZ), if l.is_finite() { *l } else { 0.01 }],
        Some([_, l]) => [100.0, if l.is_finite() { *l } else { 0.01 }],
        None => [100.0, 0.01],
    }
}

/// The random vibration analysis with `table`, `direction`, ζ, the interpolation and the most
/// modes brought to what the engine accepts (ζ into `[0.001, 0.99]`, modes into `1..=60`; a
/// table [`fit_psd_table`] refuses keeps `fallback_table`).
#[must_use]
pub fn fit_psd(
    direction: [f64; 3],
    damping_ratio: f64,
    table: &[[f64; 2]],
    log_log: bool,
    max_modes: u32,
    fallback_table: &[[f64; 2]],
) -> WireAnalysisType {
    let direction = direction.map(|v| if v.is_finite() { v.clamp(-1e6, 1e6) } else { 0.0 });
    let direction = if direction.iter().all(|v| *v == 0.0) { fx_fea_types::default_floor_normal() } else { direction };
    let zeta = if damping_ratio.is_finite() { damping_ratio.clamp(MIN_PSD_DAMPING, MAX_PSD_DAMPING) } else { fx_fea_types::default_psd_damping() };
    let psd_table = fit_psd_table(table).or_else(|| fit_psd_table(fallback_table)).unwrap_or_else(|| crate::DEFAULT_PSD_TABLE.to_vec());
    WireAnalysisType::RandomVibration {
        direction,
        damping_ratio: zeta,
        psd_table,
        log_log,
        max_modes: max_modes.clamp(1, fx_engine_fea::MAX_PSD_MODES),
    }
}

/// Smallest modal damping ratio the PSD panel offers.
pub const MIN_PSD_DAMPING: f64 = 0.001;
/// Largest modal damping ratio the PSD panel offers.
pub const MAX_PSD_DAMPING: f64 = 0.99;

/// The random vibration settings: the base direction, ζ, the most modes, the interpolation and
/// the editable input PSD table (presets, add and remove rows), then what the study lacks.
fn show_psd_settings(drafts: &mut DragDrafts, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let WireAnalysisType::RandomVibration { direction, damping_ratio, psd_table, log_log, max_modes } = &study.analysis else {
        return;
    };
    let (direction, damping_ratio, log_log, max_modes) = (*direction, *damping_ratio, *log_log, *max_modes);
    let mut next = (direction, damping_ratio, psd_table.clone(), log_log, max_modes);
    ui.push_id(("fx_fea_psd", &study.id), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Base Direction:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("The axis the shaker table moves the supports along (model axes)");
            for (label, d) in PSD_DIRECTION_PRESETS {
                if ui.selectable_label(direction == d, RichText::new(label).size(t.font_small)).clicked() {
                    next.0 = d;
                }
            }
            if !PSD_DIRECTION_PRESETS.iter().any(|(_, d)| *d == direction) {
                ui.label(RichText::new("Custom").size(t.font_small).color(t.text_dim)).backing_on_hover_text("Set over MCP or the command line");
            }
        });
        ui.horizontal_wrapped(|ui| {
            let tip = "Damping ratio ζ of every mode (0.02 = 2%, typical for metal parts)";
            if let Some(v) =
                settings_value(drafts, &study.id, "psd:damping", ui, "Damping ζ:", tip, damping_ratio, 0.001, MIN_PSD_DAMPING..=MAX_PSD_DAMPING, "")
            {
                next.1 = v;
            }
            ui.label(RichText::new("Max Modes:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Modes combined at least. More are added, up to 60, where the shaking reaches higher");
            if let Some(n) = deferred_u32_edit(drafts, &study.id, "psd:max_modes", max_modes, 1..=fx_engine_fea::MAX_PSD_MODES, 0.2, ui) {
                next.4 = n;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Interpolation:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("How the level runs between breakpoints");
            for (on, label, tip) in [
                (true, "Log-Log", "Straight lines on log–log axes (constant dB per octave), as specifications give them"),
                (false, "Linear", "Straight lines on linear axes"),
            ] {
                if ui.selectable_label(log_log == on, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    next.3 = on;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Preset:").size(t.font_small).color(t.text_dim));
            for &(label, tip, table) in PSD_PRESETS {
                let on = psd_table.as_slice() == table;
                if ui.selectable_label(on, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    next.2 = table.to_vec();
                }
            }
        });
        show_psd_table(drafts, &study.id, ui, psd_table, &mut next.2);
    });
    if next != (direction, damping_ratio, psd_table.clone(), log_log, max_modes) {
        let analysis = fit_psd(next.0, next.1, &next.2, next.3, next.4, psd_table);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    if !study.constraints.iter().any(|c| !c.is_thermal()) {
        ui.label(RichText::new("Needs a support: the base shakes the part through it.").size(t.font_small).color(t.warning));
    }
    if !crate::solve_density(session, study).is_some_and(|d| d.is_finite() && d > 0.0) {
        ui.label(RichText::new("The material has no density: set one to compute the modes.").size(t.font_small).color(t.warning));
    }
}

/// The input PSD table: a Hz and a g²/Hz field per breakpoint, × to remove one (down to two),
/// and Add Row. Edits land in `next`.
fn show_psd_table(drafts: &mut DragDrafts, study_id: &str, ui: &mut egui::Ui, table: &[[f64; 2]], next: &mut Vec<[f64; 2]>) {
    let t = Tokens::get();
    let (lo, hi) = fx_engine_fea::PSD_POINTS_RANGE;
    let mut remove = None;
    egui::Grid::new("fx_fea_psd_table").num_columns(3).spacing([t.space_4, t.space_2]).show(ui, |ui| {
        ui.label(RichText::new("Hz").size(t.font_small).strong().color(t.text_dim));
        ui.label(RichText::new("g²/Hz").size(t.font_small).strong().color(t.text_dim));
        ui.label("");
        ui.end_row();
        for (i, [f, level]) in table.iter().enumerate() {
            let saved_f = if f.is_finite() { *f } else { 0.0 };
            let hz_ctrl = format!("psd:hz:{i}");
            if let Some(fv) = deferred_number_edit(drafts, study_id, &hz_ctrl, saved_f, ui, |ui, v| {
                let field = unit_number(v, 1.0).range(0.0..=MAX_PANEL_PSD_HZ).max_decimals(2);
                unit_drag_value(ui, field, Some(FeaUnit::FreqHz), None)
            }) && fv != *f
                && let Some(row) = next.get_mut(i)
            {
                row[0] = fv;
            }
            let saved_l = if level.is_finite() { *level } else { 0.0 };
            let lvl_ctrl = format!("psd:level:{i}");
            if let Some(lv) = deferred_number_edit(drafts, study_id, &lvl_ctrl, saved_l, ui, |ui, v| {
                ui.add(egui::DragValue::new(v).speed(0.0005).range(0.0..=MAX_PANEL_PSD_LEVEL).max_decimals(5))
            }) && lv != *level
                && let Some(row) = next.get_mut(i)
            {
                row[1] = lv;
            }
            if ui.add_enabled(table.len() > lo, egui::Button::new("×").small()).backing_on_hover_text("Remove this breakpoint").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove.filter(|i| *i < next.len()) {
        next.remove(i);
    }
    if ui
        .add_enabled(table.len() < hi, egui::Button::new("+ Row").small())
        .backing_on_hover_text("Add a breakpoint an octave above the last")
        .clicked()
    {
        next.push(next_psd_row(table));
    }
}

/// The kept volume fraction the panel's slider offers (10% to 90%).
pub const TOPOLOGY_PANEL_VOLUME_RANGE: std::ops::RangeInclusive<f64> = 0.10..=0.90;
/// The iteration limits the panel offers.
pub const TOPOLOGY_PANEL_ITERATIONS: std::ops::RangeInclusive<u32> = 5..=fx_engine_fea::MAX_TOPOLOGY_ITERATIONS;
/// The penalty exponents the panel offers.
pub const TOPOLOGY_PANEL_PENALTY: std::ops::RangeInclusive<f64> = 1.0..=5.0;
/// A newly typed filter radius (mm) when Auto is turned off.
pub const DEFAULT_TOPOLOGY_FILTER_MM: f64 = 2.0;

/// How a topology layout's edges come out: `crisp` sharpens the solid/void boundary by
/// projection, and `min_member_thickness_m` (0 = none) is the member thickness to aim for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopologyEdges {
    pub crisp: bool,
    pub min_member_thickness_m: f64,
}

impl TopologyEdges {
    /// A new study's edges: crisp, with no minimum thickness.
    pub const DEFAULT: Self = Self { crisp: true, min_member_thickness_m: 0.0 };
}

/// The topology optimization analysis `(volume_fraction, penalty, filter_radius_m,
/// max_iterations)` the engine accepts: a value it accepts stays (one stored over MCP outside the
/// panel's ranges too), any other is brought into the panel's range, and a non-positive or
/// non-finite radius is Auto. `preserve_bc_regions` keeps the supports' and loads' faces solid;
/// `symmetry_plane` mirrors the layout across the part's mid-plane normal to that axis; `edges`
/// pass through, a non-positive or non-finite minimum thickness meaning none.
#[must_use]
pub fn fit_topology(
    volume_fraction: f64,
    penalty: f64,
    filter_radius_m: f64,
    max_iterations: u32,
    preserve_bc_regions: bool,
    symmetry_plane: Option<WireSymmetryAxis>,
    edges: TopologyEdges,
) -> WireAnalysisType {
    let fit = |v: f64, r: &std::ops::RangeInclusive<f64>, fallback: f64| if v.is_finite() { v.clamp(*r.start(), *r.end()) } else { fallback };
    let (vf_lo, vf_hi) = fx_engine_fea::TOPOLOGY_VOLUME_FRACTION_RANGE;
    let volume_fraction = if volume_fraction > vf_lo && volume_fraction <= vf_hi {
        volume_fraction
    } else {
        fit(volume_fraction, &TOPOLOGY_PANEL_VOLUME_RANGE, fx_fea_types::default_topo_volume_fraction())
    };
    let radius =
        if filter_radius_m.is_finite() && filter_radius_m > 0.0 { filter_radius_m.min(fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M) } else { 0.0 };
    let max_iterations = if (1..=fx_engine_fea::MAX_TOPOLOGY_ITERATIONS).contains(&max_iterations) {
        max_iterations
    } else {
        max_iterations.clamp(*TOPOLOGY_PANEL_ITERATIONS.start(), *TOPOLOGY_PANEL_ITERATIONS.end())
    };
    WireAnalysisType::TopologyOpt {
        volume_fraction,
        penalty: fit(penalty, &TOPOLOGY_PANEL_PENALTY, fx_fea_types::default_topo_penalty()),
        filter_radius_m: radius,
        max_iterations,
        preserve_bc_regions,
        symmetry_plane,
        crisp_edges: edges.crisp,
        min_member_thickness_m: positive_or_zero(edges.min_member_thickness_m).min(fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M),
    }
}

/// `v` when finite and positive, else 0.
fn positive_or_zero(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// The topology settings' mirror-symmetry choices, `None` first.
const SYMMETRY_CHOICES: [(&str, Option<WireSymmetryAxis>); 4] =
    [("None", None), ("X", Some(WireSymmetryAxis::X)), ("Y", Some(WireSymmetryAxis::Y)), ("Z", Some(WireSymmetryAxis::Z))];

/// The topology optimization settings: the kept volume, the penalty, the filter radius (Auto or
/// millimetres) and the iteration limit, then what the study still lacks.
fn show_topology_settings(drafts: &mut DragDrafts, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let WireAnalysisType::TopologyOpt {
        volume_fraction,
        penalty,
        filter_radius_m,
        max_iterations,
        preserve_bc_regions,
        symmetry_plane,
        crisp_edges,
        min_member_thickness_m,
    } = study.analysis
    else {
        return;
    };
    let now = (volume_fraction, penalty, filter_radius_m, max_iterations, preserve_bc_regions, symmetry_plane, crisp_edges, min_member_thickness_m);
    let mut next = now;
    ui.push_id(("fx_fea_topology", &study.id), |ui| {
        ui.horizontal(|ui| {
            let tip = "Share of the part's volume the layout keeps";
            ui.label(RichText::new("Keep:").size(t.font_small).color(t.text_dim)).backing_on_hover_text(tip);
            let saved_pct = if volume_fraction.is_finite() { volume_fraction * 100.0 } else { 40.0 };
            let range = (*TOPOLOGY_PANEL_VOLUME_RANGE.start() * 100.0)..=(*TOPOLOGY_PANEL_VOLUME_RANGE.end() * 100.0);
            if let Some(pct) = deferred_number_edit(drafts, &study.id, "topo:keep_pct", saved_pct, ui, |ui, v| {
                solidcraft_ui_kit::slider(ui, v, range, Slider { format: format_pct, ..Default::default() })
            }) && (pct / 100.0 - volume_fraction).abs() > 1e-9
            {
                next.0 = pct.round() / 100.0;
            }
        });
        ui.horizontal_wrapped(|ui| {
            let tip = "SIMP penalty p: higher pushes the layout to solid or void (3 is usual)";
            if let Some(v) = settings_value(drafts, &study.id, "topo:penalty", ui, "Penalty p:", tip, penalty, 0.05, TOPOLOGY_PANEL_PENALTY, "") {
                next.1 = v;
            }
            ui.label(RichText::new("Iterations:").size(t.font_small).color(t.text_dim))
                .backing_on_hover_text("Most optimization iterations. Studies usually settle at 75 to 100.");
            if let Some(n) = deferred_u32_edit(drafts, &study.id, "topo:iterations", max_iterations, TOPOLOGY_PANEL_ITERATIONS, 0.2, ui) {
                next.3 = n;
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut auto = !(filter_radius_m.is_finite() && filter_radius_m > 0.0);
            let tip = "Smooth the layout over 1.8 × the mean element edge (avoids checkerboards)";
            if ui.checkbox(&mut auto, RichText::new("Auto filter").size(t.font_small)).backing_on_hover_text(tip).changed() {
                next.2 = if auto { 0.0 } else { DEFAULT_TOPOLOGY_FILTER_MM * 1e-3 };
            }
            if !auto {
                let top = fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M * 1e3;
                if let Some(v) = settings_value(
                    drafts,
                    &study.id,
                    "topo:radius_mm",
                    ui,
                    "Radius:",
                    "Sensitivity filter radius",
                    filter_radius_m * 1e3,
                    0.05,
                    0.01..=top,
                    " mm",
                ) {
                    next.2 = v * 1e-3;
                }
            }
        });
        let mut keep = preserve_bc_regions;
        let tip = "Keep the material under the supports and loads solid, so the layout always reaches them";
        if ui.checkbox(&mut keep, RichText::new("Preserve BC/Load Faces").size(t.font_small)).backing_on_hover_text(tip).changed() {
            next.4 = keep;
        }
        ui.horizontal_wrapped(|ui| {
            let tip = "Mirror the layout across the part's mid-plane normal to this axis";
            ui.label(RichText::new("Mirror Symmetry:").size(t.font_small).color(t.text_dim)).backing_on_hover_text(tip);
            for (label, axis) in SYMMETRY_CHOICES {
                if ui.selectable_label(symmetry_plane == axis, RichText::new(label).size(t.font_small)).clicked() {
                    next.5 = axis;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut crisp = crisp_edges;
            let tip = "Sharpen the layout to solid or void, so the exported shape is the one that was optimized";
            if ui.checkbox(&mut crisp, RichText::new("Crisp edges").size(t.font_small)).backing_on_hover_text(tip).changed() {
                next.6 = crisp;
            }
            let tip = "Member thickness to aim for (0 = none). It smooths the layout over a wider distance. Thinner spots can \
                still remain, so measure the final shape.";
            let top = fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M * 1e3;
            if let Some(v) = settings_value(
                drafts,
                &study.id,
                "topo:min_thickness_mm",
                ui,
                "Thickness to aim for:",
                tip,
                positive_or_zero(min_member_thickness_m) * 1e3,
                0.05,
                0.0..=top,
                " mm",
            ) {
                next.7 = v * 1e-3;
            }
        });
    });
    if next != now {
        let edges = TopologyEdges { crisp: next.6, min_member_thickness_m: next.7 };
        let analysis = fit_topology(next.0, next.1, next.2, next.3, next.4, next.5, edges);
        if analysis != study.analysis {
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    }
    if !crate::is_single_solid(study) {
        ui.label(RichText::new("Needs a single solid body (no extra bodies, no shell).").size(t.font_small).color(t.warning));
    } else if !study.loads.iter().any(|l| !l.is_thermal()) || !study.constraints.iter().any(|c| !c.is_thermal()) {
        hint(ui, "Add a support and a load: the layout is made stiffest against them.");
    }
}

/// A mode-count stepper (`−`, the count, `+`) over `1..=MAX_PANEL_MODES`; returns a new count.
fn modes_stepper(drafts: &mut DragDrafts, study_id: &str, ui: &mut egui::Ui, modes: u32) -> Option<u32> {
    let t = Tokens::get();
    let mut out = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Modes:").size(t.font_small).color(t.text_dim));
        let top = MAX_PANEL_MODES.max(modes);
        if ui.add_enabled(modes > 1, egui::Button::new("−").small()).backing_on_hover_text("One mode fewer").clicked() {
            out = Some(modes.saturating_sub(1).max(1));
        }
        if let Some(n) = deferred_u32_edit(drafts, study_id, "modes:count", modes, 1..=top, 0.1, ui) {
            out = Some(n.clamp(1, top));
        }
        if ui.add_enabled(modes < MAX_PANEL_MODES, egui::Button::new("+").small()).backing_on_hover_text("One mode more").clicked() {
            out = Some((modes + 1).min(MAX_PANEL_MODES));
        }
    });
    out
}

/// The buckling settings: the mode count and an optional load-factor shift.
fn show_buckle_settings(
    drafts: &mut DragDrafts,
    study: &FeaStudy,
    modes: u32,
    shift: Option<f64>,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let push = |actions: &mut Vec<(String, Value)>, modes: u32, shift: Option<f64>| {
        let analysis = WireAnalysisType::Buckle { modes, shift: shift.filter(|v| v.is_finite()) };
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
    };
    if let Some(n) = modes_stepper(drafts, &study.id, ui, modes) {
        push(actions, n, shift);
    }
    ui.horizontal(|ui| {
        let mut slot = shift;
        let mut changed = false;
        let mut on = slot.is_some();
        if ui.checkbox(&mut on, "Shift").backing_on_hover_text("Look for load factors near this value").changed() {
            slot = on.then_some(1.0);
            changed = true;
        }
        if let Some(v) = slot.as_mut()
            && let Some(next_v) = deferred_number_edit(drafts, &study.id, "buckle:shift", *v, ui, |ui, val| {
                let field = unit_number(val, 0.05).range(-1e6..=1e6).prefix("λ ≈ ");
                unit_drag_value(ui, field, Some(FeaUnit::Scalar), None)
            })
        {
            *v = next_v;
            changed = true;
        }
        if changed && slot != shift {
            push(actions, modes, slot);
        }
    });
    if study.constraints.is_empty() || study.loads.is_empty() {
        hint(ui, "Linear buckling needs supports and at least one load: the load factors scale that preload.");
    }
}

fn show_constraints(st: &mut State, owner: DraftOwner, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let mut remove: Option<usize> = None;
    for (i, c) in study.constraints.iter().enumerate().filter(|(_, c)| !c.is_thermal()) {
        let editing_this =
            st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::Constraint(_)));
        let (edit, rm, hovered) = item_row(ui, describe_constraint(c), editing_this);
        if hovered {
            st.hovered_bc_idx = Some(i);
        }
        if rm {
            remove = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit::new(owner, &study.id, i, SetupEditItem::Constraint(c.clone())));
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::Constraint(work), .. }) = st.editing.as_mut() {
            let mut params = work.clone();
            let (name, faces) = constraint_parts_mut(work);
            let outcome = edit_frame(ui, name, Some((&mut *faces.0, &mut *faces.1)), picks, |ui| constraint_params(ui, &mut params));
            // Copy the edited parameters back, keeping the frame's name and faces.
            let (name, names, refs) = (name.clone(), faces.0.clone(), faces.1.clone());
            *work = params;
            let (n, (f, r)) = constraint_parts_mut(work);
            (*n, *f, *r) = (name, names, refs);
            match outcome {
                Some(true) => {
                    let saved = work.clone();
                    let mut next = study.constraints.clone();
                    if draft_still_fits(st, owner, study)
                        && let Some(slot) = next.get_mut(i)
                    {
                        *slot = saved;
                        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
                    }
                    st.editing = None;
                }
                Some(false) => st.editing = None,
                None => {}
            }
        }
    }
    if let Some(idx) = remove {
        let mut next = study.constraints.clone();
        if idx < next.len() {
            next.remove(idx);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
            st.editing = None;
        }
    }

    // Builder: kind dropdown, its fields, then Add on the picked faces.
    ui.horizontal(|ui| {
        ui.label(RichText::new("Add support:").size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::dropdown(ui, "fx_fea_add_support", &mut st.draft_bc_kind, &BC_KINDS).changed() {
            st.draft_bc = bc_template(st.draft_bc_kind);
        }
        if ui.add_enabled(!picks.is_empty(), egui::Button::new("+ Add")).backing_on_hover_text("Add this support on the picked faces").clicked() {
            let taken: Vec<&str> = study.constraints.iter().map(|c| fx_engine_fea::constraint_faces(c).0).collect();
            let mut item = st.draft_bc.clone();
            let (name, (names, refs)) = constraint_parts_mut(&mut item);
            *name = next_name(BC_KINDS.get(st.draft_bc_kind).copied().unwrap_or("Support"), &taken);
            picks.apply(names, refs);
            let mut next = study.constraints.clone();
            next.push(item);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
        }
    });
    if bc_kind_index(&st.draft_bc) != st.draft_bc_kind {
        st.draft_bc = bc_template(st.draft_bc_kind);
    }
    constraint_params(ui, &mut st.draft_bc);
}

fn show_loads(st: &mut State, owner: DraftOwner, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let mut remove: Option<usize> = None;
    for (i, load) in study.loads.iter().enumerate().filter(|(_, l)| !l.is_thermal()) {
        let editing_this = st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::Load(_)));
        let (edit, rm, hovered) = item_row(ui, describe_load(load), editing_this);
        if hovered {
            st.hovered_load_idx = Some(i);
        }
        if rm {
            remove = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit::new(owner, &study.id, i, SetupEditItem::Load(load.clone())));
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::Load(work), .. }) = st.editing.as_mut() {
            let mut params = work.clone();
            let (name, faces) = load_parts_mut(work);
            let outcome = edit_frame(ui, name, faces, picks, |ui| load_params(ui, &mut params));
            let (name, faces) = {
                let (n, f) = load_parts_mut(work);
                (n.clone(), f.map(|(names, refs)| (names.clone(), refs.clone())))
            };
            *work = params;
            let (n, f) = load_parts_mut(work);
            *n = name;
            if let (Some((names_slot, refs_slot)), Some((names, refs))) = (f, faces) {
                (*names_slot, *refs_slot) = (names, refs);
            }
            match outcome {
                Some(true) => {
                    let saved = work.clone();
                    let mut next = study.loads.clone();
                    if draft_still_fits(st, owner, study)
                        && let Some(slot) = next.get_mut(i)
                    {
                        *slot = saved;
                        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
                    }
                    st.editing = None;
                }
                Some(false) => st.editing = None,
                None => {}
            }
        }
    }
    if let Some(idx) = remove {
        let mut next = study.loads.clone();
        if idx < next.len() {
            next.remove(idx);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
            st.editing = None;
        }
    }

    if load_kind_index(&st.draft_load) != st.draft_load_kind {
        st.draft_load = load_template(st.draft_load_kind);
    }
    let needs_faces = fx_engine_fea::load_faces(&st.draft_load).is_some();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Add load:").size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::dropdown(ui, "fx_fea_add_load", &mut st.draft_load_kind, &LOAD_KINDS).changed() {
            st.draft_load = load_template(st.draft_load_kind);
        }
        let can_add = !needs_faces || !picks.is_empty();
        let tip = if needs_faces { "Add this load on the picked faces" } else { "Add this load to the whole body" };
        if ui.add_enabled(can_add, egui::Button::new("+ Add")).backing_on_hover_text(tip).clicked() {
            let taken: Vec<&str> = study.loads.iter().map(WireLoad::name).collect();
            let mut item = st.draft_load.clone();
            let (name, faces) = load_parts_mut(&mut item);
            *name = next_name(LOAD_KINDS.get(st.draft_load_kind).copied().unwrap_or("Load"), &taken);
            if let Some((names, refs)) = faces {
                picks.apply(names, refs);
            }
            let mut next = study.loads.clone();
            next.push(item);
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
        }
    });
    load_params(ui, &mut st.draft_load);
}

#[cfg(not(target_arch = "wasm32"))]
fn stage_label(stage: WireStage) -> &'static str {
    match stage {
        WireStage::Validating => "Validating",
        WireStage::Meshing => "Meshing",
        WireStage::Assembling => "Assembling",
        WireStage::Solving => "Solving",
        WireStage::RecoveringStress => "Recovering stress",
        WireStage::WritingResults => "Writing results",
    }
}

fn error_code_label(code: WireErrorCode) -> &'static str {
    match code {
        WireErrorCode::ProtocolMismatch => "Protocol mismatch",
        WireErrorCode::UnknownFace => "Unknown face",
        WireErrorCode::EmptyBoundaryFace => "Empty boundary face",
        WireErrorCode::UnderConstrained => "Under-constrained",
        WireErrorCode::SingularMatrix => "Singular matrix",
        WireErrorCode::MeshQuality => "Mesh quality",
        WireErrorCode::LimitExceeded => "Limit exceeded",
        WireErrorCode::InvalidInput => "Invalid input",
        WireErrorCode::Cancelled => "Cancelled",
        WireErrorCode::Internal => "Internal error",
    }
}

fn draw_status_badge(st: &State, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let badge = if st.is_running() {
        Some(("Running", t.accent, t.accent_soft))
    } else {
        match &st.status {
            ResultStatus::Empty => None,
            ResultStatus::UpToDate if st.is_drop_result() || st.current_convergence().is_some_and(|r| r.safety_factor_withheld) => {
                Some(("Up to date", t.text, t.panel_header))
            }
            ResultStatus::UpToDate => Some(("Up to date", t.form_success, t.form_success_fill)),
            ResultStatus::Checking => Some(("Checking…", t.accent, t.accent_soft)),
            ResultStatus::Stale { .. } => Some(("Stale", t.warning, t.warning.gamma_multiply(0.18))),
            ResultStatus::BrokenBc { .. } => Some(("Broken BC", t.form_error, t.form_error_fill)),
            ResultStatus::Failed { .. } => Some(("Failed", t.form_error, t.form_error_fill)),
        }
    };
    if let Some((label, fg, bg)) = badge {
        egui::Frame::new().fill(bg).corner_radius(t.radius_sm).inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
            ui.label(RichText::new(label).size(t.font_badge).strong().color(fg));
        });
    }
}

/// What the solve bar offers to fix: the material property the study still lacks, and the
/// solved-with material the one-click defaults start from.
#[derive(Clone, Copy)]
struct SolveFix<'a> {
    gap: Option<crate::MaterialGap>,
    /// The first property any of the study's bodies lacks (what the not-ready hint names).
    any_gap: Option<crate::MaterialGap>,
    material: &'a WireMaterial,
}

/// Whether the solve bar offers Re-solve for `study`: its results are on screen and up to date,
/// so Solve Study would only reuse the cached result.
#[must_use]
pub fn offers_resolve(st: &State, study: &FeaStudy) -> bool {
    st.status == ResultStatus::UpToDate
        && st.result_study_id.as_deref() == Some(study.id.as_str())
        && st.last_result.as_ref().is_some_and(|r| r.study_id == study.id)
}

#[allow(clippy::too_many_arguments)]
fn show_solve_bar(
    st: &State,
    study: &FeaStudy,
    readiness: &Result<(), String>,
    fix: SolveFix<'_>,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
    start_solve_study: &mut Option<(FeaStudy, bool)>,
    cancel_solve: &mut bool,
) {
    let t = Tokens::get();
    ui.separator();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (st, readiness, start_solve_study, cancel_solve, fix.any_gap);
        ui.label(RichText::new("Native fea-worker is required to solve (browser solve not yet available).").size(t.font_small).color(t.text_dim));
        show_material_fixes(study, fix, ui, actions);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if st.is_running() {
            let headline = match &st.active_progress {
                Some(p) => {
                    let stage = stage_label(p.stage);
                    match p.fraction {
                        Some(f) if f.is_finite() => format!("{stage}… ({:.0}%)", (f.clamp(0.0, 1.0) * 100.0)),
                        _ => format!("{stage}…"),
                    }
                }
                None => "Starting fea-worker…".to_owned(),
            };
            let headline = if st.is_converging() { format!("Mesh study · {headline}") } else { headline };
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(headline).color(t.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        *cancel_solve = true;
                    }
                });
            });
            if let Some(p) = &st.active_progress {
                if !p.message.trim().is_empty() {
                    ui.add(egui::Label::new(RichText::new(&p.message).size(t.font_small).color(t.text_dim)).wrap());
                }
                if let Some(f) = p.fraction
                    && f.is_finite()
                {
                    let frac = f.clamp(0.0, 1.0);
                    let bar_size = Vec2::new(ui.available_width().max(120.0), 6.0);
                    let (bar_rect, _) = ui.allocate_exact_size(bar_size, egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(bar_rect, 2.0, t.panel_header);
                    if frac > 0.0 {
                        let fill_rect = Rect::from_min_max(bar_rect.min, pos2(bar_rect.left() + bar_rect.width() * frac, bar_rect.bottom()));
                        painter.rect_filled(fill_rect, 2.0, t.accent);
                    }
                    painter.rect_stroke(bar_rect, 2.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
                }
            }
        } else {
            let ready = readiness.is_ok();
            let kind = StudyKind::of(&study.analysis);
            let tip = match kind {
                StudyKind::Static => "Mesh and run linear static FEA in fea-worker",
                StudyKind::Modal => "Mesh and extract natural frequencies and mode shapes in fea-worker",
                StudyKind::Buckling => "Mesh, solve the preload and extract buckling load factors and mode shapes in fea-worker",
                StudyKind::Thermal => "Mesh and solve steady heat conduction (temperatures and heat flux) in fea-worker",
                StudyKind::ThermalStress => "Mesh, solve the temperatures, then the stress of the thermal expansion in fea-worker",
                StudyKind::Nonlinear => {
                    "Mesh and solve nonlinear static FEA in load increments (large deformation, plasticity, contact) in fea-worker"
                }
                StudyKind::TransientThermal => "Mesh and solve heat conduction over time (temperatures at each time step) in fea-worker",
                StudyKind::Harmonic => "Mesh and solve the steady vibration amplitude at each frequency of the sweep in fea-worker",
                StudyKind::Topology => "Mesh and iterate SIMP topology optimization (material density per element) in fea-worker",
                StudyKind::DropTest => "Mesh and simulate the impact on the floor in small explicit time steps in fea-worker",
                StudyKind::RandomPsd => "Mesh, extract the modes and combine their response to the input PSD (1σ and 3σ) in fea-worker",
                StudyKind::Cfd => CFD_STUDY_TIP,
            };
            ui.horizontal(|ui| {
                if ui.add_enabled(ready, egui::Button::new("Solve Study")).backing_on_hover_text(tip).clicked() {
                    *start_solve_study = Some((study.clone(), false));
                }
                if ready
                    && offers_resolve(st, study)
                    && ui
                        .button("Re-solve")
                        .backing_on_hover_text("Mesh and solve again in fea-worker, ignoring the cached result (Solve Study reuses it)")
                        .clicked()
                {
                    *start_solve_study = Some((study.clone(), true));
                }
                if !ready {
                    ui.label(RichText::new(not_ready_hint(study, fix.any_gap.or(fix.gap))).size(t.font_small).color(t.text_dim));
                }
            });
            show_material_fixes(study, fix, ui, actions);
        }
    }
}

/// The one-click material fixes under the solve bar, when the study lacks a material property.
fn show_material_fixes(study: &FeaStudy, fix: SolveFix<'_>, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let Some(gap) = fix.gap else { return };
    let tip = match gap {
        crate::MaterialGap::Density => "Fill in the density, thermal conductivity and specific heat",
        crate::MaterialGap::Conductivity => "Fill in the thermal conductivity, specific heat and density",
        crate::MaterialGap::SpecificHeat => "Fill in the specific heat, density and thermal conductivity",
        crate::MaterialGap::Expansion => "Fill in the thermal expansion, conductivity, specific heat and density",
    };
    ui.horizontal_wrapped(|ui| {
        for (label, preset) in MATERIAL_FIXES {
            if ui.small_button(label).backing_on_hover_text(tip).clicked() {
                actions.push(("sim.study.update".to_owned(), material_fix_params(study, fix.material, preset)));
            }
        }
    });
}

/// Under the solve bar: the warning that the study's body has no CAD material, so it would solve
/// with the fallback ([`crate::fallback_material_note`]), and the one click that sets steel.
fn show_fallback_material_note(session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let Some(note) = crate::fallback_material_note(session, study) else { return };
    let t = Tokens::get();
    ui.add(egui::Label::new(RichText::new(note).size(t.font_small).color(t.warning)).wrap());
    let tip = "Use Structural Steel as the study's own material (stops following the CAD body's material)";
    if ui.small_button(MATERIAL_FIXES[0].0).backing_on_hover_text(tip).clicked() {
        actions.push(("sim.study.update".to_owned(), fallback_fix_params(study)));
    }
}

/// The `sim.study.update` of the fallback-material warning's one click: full steel defaults as the
/// study's own material.
#[must_use]
pub fn fallback_fix_params(study: &FeaStudy) -> Value {
    material_fix_params(study, &preset_material(MATERIAL_FIXES[0].1), MATERIAL_FIXES[0].1)
}

/// The solve bar's one-click material fixes: the button text and its [`MATERIAL_PRESETS`] index.
const MATERIAL_FIXES: [(&str, usize); 2] = [("Apply Steel defaults", 0), ("Apply Aluminium defaults", 1)];

/// `base` (the solved-with material) with preset `preset`'s physical properties: its density,
/// thermal conductivity and specific heat, plus its expansion when `base` has none. The elastic
/// properties and the name stay, so only what the study lacked changes.
#[must_use]
pub fn material_with_defaults(base: &WireMaterial, preset: usize) -> WireMaterial {
    let p = MATERIAL_PRESETS.get(preset).unwrap_or(&MATERIAL_PRESETS[0]);
    let mut m = base.clone();
    m.density_kg_m3 = Some(p.density_kg_m3);
    m.conductivity_w_m_k = Some(p.conductivity_w_m_k);
    m.specific_heat_j_kg_k = Some(p.specific_heat_j_kg_k);
    if !m.thermal_expansion_1_k.is_some_and(f64::is_finite) {
        m.thermal_expansion_1_k = Some(p.expansion_1_k);
    }
    m
}

/// The `sim.study.update` of a one-click material fix: the filled material as the study's own
/// (a CAD material would otherwise win over it).
#[must_use]
pub fn material_fix_params(study: &FeaStudy, base: &WireMaterial, preset: usize) -> Value {
    json!({"id": study.id, "material": material_with_defaults(base, preset), "use_cad_material": false})
}

/// The solve bar's short reason `study` cannot solve: its missing setup first, then `gap`.
#[must_use]
pub fn not_ready_hint(study: &FeaStudy, gap: Option<crate::MaterialGap>) -> &'static str {
    let material = match gap {
        Some(crate::MaterialGap::Density) => "Needs a material density",
        Some(crate::MaterialGap::Conductivity) => "Needs a thermal conductivity",
        Some(crate::MaterialGap::SpecificHeat) => "Needs a specific heat",
        Some(crate::MaterialGap::Expansion) => "Needs a thermal expansion coefficient",
        None => "Check the material",
    };
    let shell = study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some());
    match StudyKind::of(&study.analysis) {
        StudyKind::Modal => material,
        StudyKind::Buckling if crate::needs_mass(study) && !study.constraints.is_empty() && gap.is_some() => material,
        StudyKind::Nonlinear if !study.contacts.is_empty() && !study.is_multibody() => "Contact pairs need two bodies",
        StudyKind::Static | StudyKind::Buckling | StudyKind::Nonlinear => "Add >=1 support & >=1 load",
        StudyKind::Thermal | StudyKind::ThermalStress if !crate::has_heat_sink(study) => "Add a Temperature or Convection",
        StudyKind::ThermalStress if !study.constraints.iter().any(|c| !c.is_thermal()) => "Add >=1 support",
        StudyKind::Thermal | StudyKind::ThermalStress => material,
        StudyKind::TransientThermal if !has_thermal_condition(study) => "Add a temperature, heat or convection",
        StudyKind::TransientThermal => material,
        StudyKind::Harmonic if !study.loads.iter().any(|l| !l.is_thermal()) => "Add >=1 load",
        StudyKind::Harmonic => material,
        StudyKind::Topology if !crate::is_single_solid(study) => "Needs one solid body",
        StudyKind::Topology => "Add >=1 support & >=1 load",
        StudyKind::DropTest if shell => "Needs solid bodies",
        StudyKind::DropTest => material,
        StudyKind::RandomPsd if !study.constraints.iter().any(|c| !c.is_thermal()) => "Add >=1 support",
        StudyKind::RandomPsd => material,
        StudyKind::Cfd if shell => "Needs a solid body",
        StudyKind::Cfd => material,
    }
}

/// Whether `study` has any thermal condition or load (what a transient thermal study needs).
fn has_thermal_condition(study: &FeaStudy) -> bool {
    study.constraints.iter().any(|c| c.is_thermal()) || study.loads.iter().any(|l| l.is_thermal())
}

fn draw_structured_error(ui: &mut egui::Ui, message: &str, wire_error: Option<&WireError>) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    egui::Frame::new().fill(t.form_error_fill).stroke(Stroke::new(1.0, t.form_error)).corner_radius(t.radius_sm).inner_margin(t.space_6).show(
        ui,
        |ui| {
            if let Some(we) = wire_error {
                let header = match &we.owner {
                    Some(owner) if !owner.trim().is_empty() => format!("{} — {}", error_code_label(we.code), owner),
                    _ => error_code_label(we.code).to_owned(),
                };
                ui.label(RichText::new(header).strong().size(t.font_small).color(t.form_error));
                ui.add(egui::Label::new(RichText::new(&we.message).size(t.font_small).color(t.text)).wrap());
                if !we.free_motions.is_empty() {
                    ui.add_space(t.space_2);
                    ui.label(RichText::new("Free rigid-body motions:").strong().size(t.font_small).color(t.form_error));
                    for motion in &we.free_motions {
                        ui.add(egui::Label::new(RichText::new(format!("• {motion}")).size(t.font_small).color(t.text)).wrap());
                    }
                }
                if let Some(hint) = &we.hint
                    && !hint.trim().is_empty()
                {
                    ui.add_space(t.space_2);
                    ui.add(egui::Label::new(RichText::new(format!("Hint: {hint}")).size(t.font_small).color(t.text_dim)).wrap());
                }
            } else {
                ui.add(egui::Label::new(RichText::new(message).size(t.font_small).color(t.form_error)).wrap());
            }
        },
    );
}

/// The element type a study's mesh uses, as the results footer names it: `Tri3` for a shell
/// section, `Tet4` for a linear mesh, else `Tet10`.
#[must_use]
pub fn mesh_element_label(study: &FeaStudy) -> &'static str {
    if study.shell.is_some() {
        return "Tri3";
    }
    let quadratic = if study.bodies.is_empty() {
        study.mesh.quadratic
    } else {
        study.bodies.iter().all(|b| b.mesh.as_ref().map_or(study.mesh.quadratic, |m| m.quadratic))
    };
    if quadratic { "Tet10" } else { "Tet4" }
}

/// The results footer's mesh line, naming `element` (from [`mesh_element_label`]).
fn mesh_line(sum: &fx_fea_types::WireResultSummary, element: &str) -> String {
    format!(
        "Mesh: {} nodes, {} {element} (min SJ {:.3})  |  {}+{} ms",
        sum.node_count, sum.element_count, sum.min_scaled_jacobian, sum.mesh_elapsed_ms, sum.solve_elapsed_ms
    )
}

fn show_results_section(st: &mut State, study: Option<&FeaStudy>, ui: &mut egui::Ui, rebuild_overlay_needed: &mut bool) {
    let t = Tokens::get();

    match &st.status {
        ResultStatus::Checking if !st.is_running() => {
            ui.add_space(t.space_4);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Checking model & cache…").size(t.font_small).color(t.text_dim));
            });
        }
        ResultStatus::Stale { reason } => {
            ui.add_space(t.space_4);
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{reason}. Live CAD geometry is shown; solve again to update results."))
                        .size(t.font_small)
                        .color(t.warning),
                )
                .wrap(),
            );
        }
        ResultStatus::BrokenBc { missing_faces } => {
            ui.add_space(t.space_4);
            egui::Frame::new()
                .fill(t.form_error_fill)
                .stroke(Stroke::new(1.0, t.form_error))
                .corner_radius(t.radius_sm)
                .inner_margin(t.space_6)
                .show(ui, |ui| {
                    ui.label(RichText::new("Broken boundary binding").strong().size(t.font_small).color(t.form_error));
                    for item in missing_faces {
                        ui.add(egui::Label::new(RichText::new(format!("• {item}")).size(t.font_small).color(t.text)).wrap());
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new("Missing faces are never auto-repaired by proximity. Re-bind to existing faces.")
                                .size(t.font_small)
                                .color(t.text_dim),
                        )
                        .wrap(),
                    );
                });
        }
        ResultStatus::Failed { message, wire_error } => {
            draw_structured_error(ui, message, wire_error.as_ref());
        }
        ResultStatus::Empty | ResultStatus::UpToDate | ResultStatus::Checking => {}
    }

    let Some(res) = st.last_result.clone() else {
        return;
    };
    if st.selected_study_id.as_deref() != Some(res.study_id.as_str()) {
        return;
    }

    let is_up_to_date = st.status == ResultStatus::UpToDate;
    let value_color = if is_up_to_date { t.text } else { t.text_dim };

    ui.add_space(t.space_4);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Results").strong().size(t.font_small).color(t.text_dim));
        if !is_up_to_date {
            ui.label(RichText::new("(stale)").size(t.font_small).color(t.warning));
        } else if res.cached {
            ui.label(RichText::new("(cached)").size(t.font_small).color(t.text_dim));
        }
    });

    let all_warnings = result_warnings(&res);
    if !all_warnings.is_empty() {
        let heading = format!("Warnings ({})", all_warnings.len());
        egui::CollapsingHeader::new(RichText::new(heading).size(t.font_small).color(t.warning))
            .id_salt("fx_fea_warnings_list")
            .default_open(all_warnings.len() <= 3)
            .show(ui, |ui| {
                for warn in &all_warnings {
                    ui.add(egui::Label::new(RichText::new(format!("• {warn}")).size(t.font_small).color(t.warning)).wrap());
                }
            });
    }
    if !res.summary.notes.is_empty() {
        let heading = format!("Notes ({})", res.summary.notes.len());
        egui::CollapsingHeader::new(RichText::new(heading).size(t.font_small).color(t.text_dim)).id_salt("fx_fea_notes_list").show(ui, |ui| {
            for note in &res.summary.notes {
                ui.add(egui::Label::new(RichText::new(format!("• {note}")).size(t.font_small).color(t.text_dim)).wrap());
            }
        });
    }

    let sum = &res.summary;
    let element = match study {
        Some(study) => mesh_element_label(study),
        None => "Tet10",
    };
    let scrub_field = if is_up_to_date { res.surface_field.as_ref() } else { None };
    if let Some(topo) = &sum.topology {
        show_topology_results(st, ui, topo, value_color, scrub_field);
        ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
        if let Some(sf) = scrub_field {
            ui.add_space(t.space_4);
            show_view_toggles(st, ui);
            if st.show_overlay && !sf.frames.is_empty() {
                show_quantity_chips(st, ui, sf, rebuild_overlay_needed);
                if let Some(overlay) = st.cached_overlay.clone() {
                    show_legend(st, ui, &overlay);
                }
            }
            show_inspect_tools(st, ui, !sf.frames.is_empty());
        }
        return;
    }
    if let Some(cfd) = &sum.cfd {
        show_cfd_results(ui, cfd, value_color);
        ui.label(
            RichText::new(format!("Solid surface: {} nodes  |  {}+{} ms", sum.node_count, sum.mesh_elapsed_ms, sum.solve_elapsed_ms))
                .size(t.font_small)
                .color(t.text_dim),
        );
        if let Some(sf) = scrub_field {
            ui.add_space(t.space_4);
            show_view_toggles(st, ui);
            if st.show_overlay && !sf.frames.is_empty() {
                show_quantity_chips(st, ui, sf, rebuild_overlay_needed);
                if let Some(overlay) = st.cached_overlay.clone() {
                    show_legend(st, ui, &overlay);
                }
            }
            show_inspect_tools(st, ui, !sf.frames.is_empty());
        }
        return;
    }
    if sum.drop_test.is_some() || sum.psd.is_some() {
        let assessment = fx_engine_fea::safety_assessment(sum, st.current_convergence());
        show_safety_assessment(ui, &assessment, sum.drop_test.is_some());
        if let Some(d) = &sum.drop_test {
            show_drop_results(st, ui, d, value_color, scrub_field);
        } else if let Some(p) = &sum.psd {
            show_psd_results(st, ui, p, value_color, scrub_field.is_some());
        }
        ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
        show_body_results(ui, sum, value_color, st.allows_strength_fields());
        if let Some(sf) = scrub_field {
            let tip = if sum.drop_test.is_some() {
                "True scale: the fall and the squash as they are"
            } else {
                "The 3σ peak at the automatic scale, one scale for both levels"
            };
            show_series_view(st, ui, sf, tip, rebuild_overlay_needed);
        }
        return;
    }
    if let Some(h) = &sum.harmonic {
        show_harmonic_results(st, ui, h, value_color, scrub_field);
        ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
        show_body_results(ui, sum, value_color, st.allows_strength_fields());
        if let Some(sf) = scrub_field {
            show_series_view(st, ui, sf, "The resonance peak's amplitude at the automatic scale", rebuild_overlay_needed);
        }
        return;
    }
    if sum.modal.is_some() || sum.buckling.is_some() {
        if let Some(buckling) = &sum.buckling {
            show_buckling_results(st, ui, buckling, value_color);
        } else if let Some(modal) = &sum.modal {
            let is_shell = study.is_some_and(|s| s.shell.is_some() || s.bodies.iter().any(|b| b.shell.is_some()));
            show_modal_results(st, ui, modal, is_shell, value_color);
        }
        ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
        if is_up_to_date && let Some(sf) = &res.surface_field {
            show_mode_view(st, ui, sf, rebuild_overlay_needed);
        }
        return;
    }
    let thermal_only = st.is_thermal_only_result();
    if let Some(tr) = &sum.transient_thermal {
        show_transient_results(st, ui, tr, value_color, scrub_field);
    }
    if let Some(thermal) = &sum.thermal {
        let labels = study.map_or_else(Vec::new, |s| if s.is_multibody() { body_labels(s) } else { vec![s.body.clone()] });
        show_thermal_results(ui, thermal, &labels, value_color);
    }
    if thermal_only {
        ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
        show_body_results(ui, sum, value_color, st.allows_strength_fields());
        if is_up_to_date && let Some(sf) = &res.surface_field {
            ui.add_space(t.space_4);
            show_view_toggles(st, ui);
            if st.show_overlay {
                // Temperatures do not move the part: no deformation slider.
                show_quantity_chips(st, ui, sf, rebuild_overlay_needed);
                if let Some(overlay) = st.cached_overlay.clone() {
                    show_legend(st, ui, &overlay);
                }
            }
            show_inspect_tools(st, ui, true);
        }
        return;
    }
    if let Some(nl) = &sum.nonlinear {
        let target = match study.map(|s| &s.analysis) {
            Some(WireAnalysisType::NonlinearStatic { arc_length: Some(arc), .. }) => arc.max_load_factor,
            _ => 1.0,
        };
        show_nonlinear_results(st, ui, nl, target, value_color, is_up_to_date && res.surface_field.is_some());
    }
    let assessment = match study {
        Some(study) => fx_engine_fea::study_safety_assessment(study, sum, st.current_convergence()),
        None => fx_engine_fea::safety_assessment(sum, st.current_convergence()),
    };
    let allow_strength = matches!(assessment.status, SafetyStatus::Converged | SafetyStatus::Diagnostic);
    let sf_text = match headline_safety_factor(st) {
        HeadlineSafetyFactor::Value(sf) if assessment.status == SafetyStatus::Converged => format!("  (SF {sf:.2})"),
        HeadlineSafetyFactor::Value(sf) if assessment.status == SafetyStatus::Diagnostic => {
            let text = format!("Diagnostic SF {sf:.2}");
            format!("  ({text})")
        }
        _ => String::new(),
    };
    ui.label(
        RichText::new(format!("Peak von Mises (nodal avg): {:.3} MPa{sf_text}", sum.max_von_mises_pa * 1e-6)).size(t.font_small).color(value_color),
    );
    show_safety_assessment(ui, &assessment, false);
    if sum.max_von_mises_pa > sum.surface_max_von_mises_pa * 1.05 && sum.surface_max_von_mises_pa > 0.0 {
        ui.label(
            RichText::new(format!(
                "Surface max: {:.3} MPa  (interior peak: {:.3} MPa)",
                sum.surface_max_von_mises_pa * 1e-6,
                sum.max_von_mises_pa * 1e-6
            ))
            .size(t.font_small)
            .color(t.text_dim),
        );
    }
    ui.label(RichText::new(format!("Max Displacement: {:.6} mm", sum.max_displacement_m * 1e3)).size(t.font_small).color(value_color));
    ui.label(RichText::new(mesh_line(sum, element)).size(t.font_small).color(t.text_dim));
    ui.label(RichText::new(format!("Equilibrium err: {:.2e}", sum.equilibrium_error_rel)).size(t.font_small).color(t.text_dim));
    if let Some(f) = &sum.fatigue {
        let unchecked = f.cycle.is_none() && fx_engine_fea::fatigue_review_warning(sum, study.and_then(|s| s.fatigue.as_ref())).is_some();
        if allow_strength && !unchecked {
            if assessment.status == SafetyStatus::Diagnostic {
                ui.label(RichText::new("Fatigue estimates are diagnostic only.").size(t.font_small).color(t.warning));
            }
            show_fatigue_results(ui, f, &sum.notes, value_color);
        } else {
            ui.label(RichText::new("Fatigue estimates withheld.").size(t.font_small).color(t.warning));
        }
    }
    show_body_results(ui, sum, value_color, allow_strength);

    if is_up_to_date && let Some(sf) = &res.surface_field {
        ui.add_space(t.space_4);
        show_view_toggles(st, ui);
        if st.show_overlay {
            show_quantity_chips(st, ui, sf, rebuild_overlay_needed);

            // Deformation scale slider
            ui.horizontal(|ui| {
                ui.label(RichText::new("Deform:").size(t.font_small).color(t.text_dim));
                if ui.small_button("Auto").clicked() {
                    st.deform_scale = st.auto_deform_scale_now();
                    *rebuild_overlay_needed = true;
                }
                if ui.small_button("0x").clicked() {
                    st.deform_scale = 0.0;
                    *rebuild_overlay_needed = true;
                }
            });
            let max_slider = st.deform_scale.max(500.0);
            let mut scale_f64 = f64::from(st.deform_scale);
            let slider_opts = Slider { format: format_scale, ..Default::default() };
            if solidcraft_ui_kit::slider(ui, &mut scale_f64, 0.0..=f64::from(max_slider), slider_opts).changed() {
                st.deform_scale = scale_f64 as f32;
                *rebuild_overlay_needed = true;
            }
            if st.deform_scale > 0.0 && !st.is_nonlinear_result() {
                show_load_ramp_bar(st, ui);
            }

            if let Some(overlay) = st.cached_overlay.clone() {
                show_legend(st, ui, &overlay);
            }
        }
        show_inspect_tools(st, ui, true);
    }
}

/// The results' warnings, deduplicated across inferred face bindings and the solver summary;
/// a buckling result's upper-bound caution is left out (its own amber box shows it).
#[must_use]
pub fn result_warnings(res: &fx_engine_fea::worker::CompletedSolve) -> Vec<String> {
    let buckling_note = res.summary.buckling.as_ref().map(|b| b.conservative_warning.trim()).filter(|w| !w.is_empty());
    let topology = res.summary.topology.is_some();
    let mut all: Vec<String> = Vec::new();
    for w in res.inferred_face_warnings.iter().chain(res.summary.warnings.iter()) {
        let is_note = buckling_note.is_some_and(|n| w.trim() == n) || (res.summary.buckling.is_some() && w.trim() == BUCKLING_CONSERVATIVE_NOTE);
        // A topology layout's 0/1 density steps jump the stress between void and solid
        // elements by design: the mesh-refinement warning is noise there.
        let topology_noise = topology && is_stress_jump_warning(w);
        if !is_note && !topology_noise && !all.iter().any(|existing| existing == w) {
            all.push(w.clone());
        }
    }
    all
}

/// Whether `warning` is the worker's element-to-element stress-jump (mesh refinement) warning.
#[must_use]
pub fn is_stress_jump_warning(warning: &str) -> bool {
    warning.to_ascii_lowercase().contains("element-to-element stress jump")
}

/// Heat balance error above which the thermal results warn (5%).
pub const HEAT_BALANCE_WARN_REL: f64 = 0.05;

/// Format the thermal heat-balance readout `(text, warn, optional hover tip)`.
///
/// When `thermal.heat_flow_negligible` is `true` (e.g. a uniform-temperature part with no heat
/// sources), reports the absolute heat residual (`0.0 W (negligible flow)`) instead of a spurious
/// relative percentage or mesh-refinement alert (B13).
#[must_use]
pub fn thermal_heat_balance_line(thermal: &WireThermalSummary) -> (String, bool, Option<&'static str>) {
    if thermal.heat_flow_negligible {
        let abs_w = thermal.heat_balance_abs_w.unwrap_or_else(|| (thermal.total_heat_in_w - thermal.total_heat_out_w).abs());
        if !abs_w.is_finite() {
            return ("Heat Balance: — (negligible flow)".to_owned(), true, None);
        }
        let residual = if abs_w < 1e-9 { "0.0 W".to_owned() } else { format!("{} W", fmt_num(abs_w)) };
        return (
            format!("Heat Balance: {residual} (negligible flow)"),
            false,
            Some("Net heat flow is effectively zero (for example a uniform-temperature body with no heat sources); relative % error is undefined."),
        );
    }
    let balance = thermal.heat_balance_error_rel;
    let off = !balance.is_finite() || balance > HEAT_BALANCE_WARN_REL;
    let pct = if balance.is_finite() { format!("{:.2}%", balance * 100.0) } else { "—".to_owned() };
    let tip = off.then_some("Heat in and heat out differ by more than 5%: refine the mesh near the boundary conditions");
    (format!("Heat Balance: {pct}"), off, tip)
}

/// The thermal results: temperature range, peak heat flux, heat in and out, and the balance.
fn show_thermal_results(ui: &mut egui::Ui, thermal: &WireThermalSummary, labels: &[String], value_color: Color32) {
    let t = Tokens::get();
    for line in thermal_result_lines(thermal).into_iter().chain(reference_result_lines(thermal, labels)) {
        ui.label(RichText::new(line).size(t.font_small).color(value_color));
    }
    let (text, off, tip) = thermal_heat_balance_line(thermal);
    let colour = if off { t.warning } else { t.text_dim };
    let resp = ui.label(RichText::new(text).size(t.font_small).color(colour));
    if let Some(tip) = tip {
        resp.backing_on_hover_text(tip);
    }
}

/// The thermal results card's lines (Heat Balance aside): `Temperature: 20.0 °C … 90.0 °C`,
/// `Max Heat Flux: 40.0 kW/m²` and `Heat In / Out: 12.5 W / 12.4 W`.
#[must_use]
pub fn thermal_result_lines(thermal: &WireThermalSummary) -> Vec<String> {
    let watts = |w: f64| if w.is_finite() { format!("{} W", fmt_num(w)) } else { "—".to_owned() };
    vec![
        format!("Temperature: {} … {}", fmt_temperature(thermal.min_temperature_c as f32), fmt_temperature(thermal.max_temperature_c as f32)),
        format!("Max Heat Flux: {}", fmt_heat_flux(thermal.max_heat_flux_w_m2 as f32)),
        format!("Heat In / Out: {} / {}", watts(thermal.total_heat_in_w), watts(thermal.total_heat_out_w)),
    ]
}

/// A thermal-stress result's stress-free temperatures: each body's effective one as the worker
/// reports it (`labels` name the bodies in order; one body needs no name), then the study's value
/// labelled as the fallback for a material without its own. An older worker that does not report
/// them per body says so. Empty for a result without a reference temperature.
#[must_use]
pub fn reference_result_lines(thermal: &WireThermalSummary, labels: &[String]) -> Vec<String> {
    let Some(study_ref) = thermal.reference_temp_c else { return Vec::new() };
    let reported = &thermal.body_reference_temps_c;
    let mut lines: Vec<String> = if reported.is_empty() {
        vec!["Stress-free: not reported per body".to_owned()]
    } else if reported.len() == 1 {
        vec![format!("Stress-free: {}", fmt_temperature(reported[0] as f32))]
    } else {
        reported
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let label = labels.get(i).cloned().unwrap_or_else(|| format!("body #{i}"));
                format!("Stress-free ({label}): {}", fmt_temperature(*v as f32))
            })
            .collect()
    };
    lines.push(format!("Study T_ref (fallback): {}", fmt_temperature(study_ref as f32)));
    lines
}

/// The 3D view controls of a mode result (modal or buckling): view toggles, the displacement
/// chips, the amplitude (Auto at 8% of the model's size), the legend and the probe readout.
fn show_mode_view(st: &mut State, ui: &mut egui::Ui, sf: &fx_fea_types::WireSurfaceField, rebuild_overlay_needed: &mut bool) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    show_view_toggles(st, ui);
    if st.show_overlay && !sf.frames.is_empty() {
        show_quantity_chips(st, ui, sf, rebuild_overlay_needed);
        // Amplitude: the mode's peak deflection as a share of the model's size.
        let frame = st.active_frame();
        let auto = auto_deform_scale_for_frame(sf, frame.idx);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Amplitude:").size(t.font_small).color(t.text_dim));
            if ui.small_button("Auto").backing_on_hover_text("Peak deflection at 8% of the model's size").clicked() {
                st.deform_scale = auto;
                *rebuild_overlay_needed = true;
            }
        });
        if auto > 0.0 && auto.is_finite() {
            let mut pct = f64::from(st.deform_scale / auto * AUTO_MODE_PCT);
            let slider_opts = Slider { format: format_pct, ..Default::default() };
            let top = pct.max(f64::from(4.0 * AUTO_MODE_PCT));
            if solidcraft_ui_kit::slider(ui, &mut pct, 0.0..=top, slider_opts).changed() && pct.is_finite() {
                st.deform_scale = (pct as f32) / AUTO_MODE_PCT * auto;
                *rebuild_overlay_needed = true;
            }
        }
        if let Some(overlay) = st.cached_overlay.clone() {
            show_legend(st, ui, &overlay);
        }
    }
    show_inspect_tools(st, ui, !sf.frames.is_empty());
}

/// The 3D view controls of a harmonic, drop test or random vibration result: view toggles, the
/// field chips, the deformation scale (Auto as `auto_tip` says: one scale for every frame), the
/// legend and the probe readout.
fn show_series_view(st: &mut State, ui: &mut egui::Ui, sf: &WireSurfaceField, auto_tip: &str, rebuild_overlay_needed: &mut bool) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    show_view_toggles(st, ui);
    if st.show_overlay && !sf.frames.is_empty() {
        show_quantity_chips(st, ui, sf, rebuild_overlay_needed);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Deform:").size(t.font_small).color(t.text_dim));
            if ui.small_button("Auto").backing_on_hover_text(auto_tip).clicked() {
                st.deform_scale = st.auto_deform_scale_now();
                *rebuild_overlay_needed = true;
            }
            if ui.small_button("0x").clicked() {
                st.deform_scale = 0.0;
                *rebuild_overlay_needed = true;
            }
        });
        let max_slider = st.deform_scale.max(500.0);
        let mut scale_f64 = f64::from(st.deform_scale);
        let slider_opts = Slider { format: format_scale, ..Default::default() };
        if solidcraft_ui_kit::slider(ui, &mut scale_f64, 0.0..=f64::from(max_slider), slider_opts).changed() {
            st.deform_scale = scale_f64 as f32;
            *rebuild_overlay_needed = true;
        }
        if let Some(overlay) = st.cached_overlay.clone() {
            show_legend(st, ui, &overlay);
        }
    }
    show_inspect_tools(st, ui, !sf.frames.is_empty());
}

/// The automatic mode-shape amplitude, as a percentage of the model's size.
const AUTO_MODE_PCT: f32 = 8.0;

/// The quantities the field chips offer for the results on screen: the displacement ones of a
/// mode or a harmonic response, the thermal ones of a pure (steady or transient) thermal solve,
/// all of a thermal stress solve, else the structural ones.
#[must_use]
pub fn offered_quantities(st: &State) -> Vec<ResultQuantity> {
    let frame = st.active_frame();
    let (thermal_only, thermal) = (st.is_thermal_only_result(), st.has_thermal_result());
    let field = st.last_result.as_ref().and_then(|r| r.surface_field.as_ref());
    let strength = st.allows_strength_fields();
    ResultQuantity::ALL
        .iter()
        .copied()
        .filter(|q| {
            if !strength && (*q == ResultQuantity::SafetyFactor || q.is_fatigue()) {
                return false;
            }
            if frame.is_mode || st.is_harmonic_result() {
                // Mode shapes and harmonic responses carry displacements only.
                q.is_displacement()
            } else if st.is_cfd_result() {
                // Airflow: velocity and pressure, and the temperature with conjugate heat
                // transfer; only the fields the solve wrote.
                (q.is_cfd() || *q == ResultQuantity::TemperatureC)
                    && field.is_some_and(|sf| quantity_available(sf, crate::overlay::FrameSel::STATIC, *q))
            } else if q.is_field_gated() {
                // Plastic strain, contact pressure and the fatigue fields: only when the solve
                // wrote their field (in any increment; a frame without it disables the chip).
                field.is_some_and(|sf| (0..sf.frames.len()).any(|k| quantity_available(sf, crate::overlay::FrameSel::increment(k), *q)))
            } else if thermal_only {
                q.is_thermal()
            } else if *q == ResultQuantity::SafetyFactor {
                st.body_yields.any_positive()
            } else {
                thermal || q.is_structural()
            }
        })
        .collect()
}

/// The field selector chips (see [`offered_quantities`]) plus a subtle fallback notice when the
/// active frame temporarily renders another quantity (C1).
fn show_quantity_chips(st: &mut State, ui: &mut egui::Ui, sf: &fx_fea_types::WireSurfaceField, rebuild_overlay_needed: &mut bool) {
    let t = Tokens::get();
    let frame = st.active_frame();
    ui.add_space(t.space_2);
    ui.horizontal_wrapped(|ui| {
        for q in offered_quantities(st) {
            let available = quantity_available_with(sf, frame, q, &st.body_yields);
            let chip = ui.add_enabled(available, egui::Button::selectable(st.quantity == q, q.short_label_for(frame.is_mode)));
            let chip =
                if available { chip.backing_on_hover_text(q.label_for(frame.is_mode)) } else { chip.backing_on_hover_text("Not in these results") };
            if chip.clicked() && st.quantity != q {
                st.set_quantity(q);
                *rebuild_overlay_needed = false;
            }
        }
    });
    if let Some(note) = st.quantity_fallback_note() {
        ui.add(egui::Label::new(RichText::new(note).size(t.font_small).color(t.text_dim)).wrap());
    }
}

/// Modal results: total or modeled shell mass, rigid-body modes, the clickable mode table and
/// the animation bar.
fn show_modal_results(st: &mut State, ui: &mut egui::Ui, modal: &WireModalSummary, is_shell: bool, value_color: Color32) {
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        if is_shell {
            ui.label(RichText::new(format!("Modeled Shell Mass: {:.3} kg", modal.total_mass_kg)).size(t.font_small).color(value_color))
                .backing_on_hover_text(
                    "Mass of the modeled thin-wall shell mesh (surface area × shell thickness × density), distinct from CAD solid mass",
                );
        } else {
            ui.label(RichText::new(format!("Total Mass: {:.3} kg", modal.total_mass_kg)).size(t.font_small).color(value_color));
        }
        if modal.rigid_body_mode_count > 0 {
            let n = modal.rigid_body_mode_count;
            draw_pill(ui, &format!("{n} rigid-body mode{}", if n == 1 { "" } else { "s" }), t.warning, t.warning.gamma_multiply(0.18))
                .backing_on_hover_text("Near-0 Hz modes: the body can move without deforming. Add supports to remove them.");
        }
    });
    let cum = modal.cumulative_mass_ratio;
    ui.label(
        RichText::new(format!("Effective mass X / Y / Z: {:.0}% / {:.0}% / {:.0}%", cum[0] * 100.0, cum[1] * 100.0, cum[2] * 100.0))
            .size(t.font_small)
            .color(t.text_dim),
    );
    if modal.modes.is_empty() {
        ui.label(RichText::new("No modes found in the requested range.").size(t.font_small).color(t.warning));
        return;
    }

    let active = st.active_frame().idx;
    let mut pick: Option<usize> = None;
    egui::Grid::new("fx_fea_mode_table").num_columns(5).min_col_width(24.0).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        for head in ["#", "Freq (Hz)", "X %", "Y %", "Z %"] {
            ui.label(RichText::new(head).size(t.font_small).strong().color(t.text_dim));
        }
        ui.end_row();
        for (i, m) in modal.modes.iter().enumerate() {
            let label = if m.is_rigid_body { format!("{} (rigid)", m.mode_number) } else { m.mode_number.to_string() };
            if ui
                .add(egui::Button::selectable(i == active, RichText::new(label).size(t.font_small)).wrap_mode(egui::TextWrapMode::Extend))
                .backing_on_hover_text("Show this mode shape")
                .clicked()
            {
                pick = Some(i);
            }
            if ui
                .add(
                    egui::Button::selectable(i == active, RichText::new(fmt_value(m.frequency_hz as f32)).size(t.font_small))
                        .wrap_mode(egui::TextWrapMode::Extend),
                )
                .clicked()
            {
                pick = Some(i);
            }
            for r in m.effective_mass_ratio {
                ui.label(RichText::new(format!("{:.1}", r * 100.0)).size(t.font_small).color(t.text));
            }
            ui.end_row();
        }
    });
    if let Some(i) = pick {
        st.set_active_mode(i);
    }
    let title = modal.modes.get(st.active_frame().idx).map(|m| format!("Mode {} · {} Hz", m.mode_number, fmt_value(m.frequency_hz as f32)));
    show_animation_bar(st, ui, title);
}

/// The colour of a buckling load factor: at or below 1 the part buckles under its preload
/// (`error`), below 2 the margin is low (`warning`), else it is a healthy margin.
#[must_use]
pub fn load_factor_color(lambda: f64) -> Color32 {
    let t = Tokens::get();
    if !lambda.is_finite() || lambda <= 1.0 {
        t.error
    } else if lambda < 2.0 {
        t.warning
    } else {
        t.form_success
    }
}

/// Fallback caution when the worker sent none.
const BUCKLING_CONSERVATIVE_NOTE: &str =
    "Linear buckling assumes perfect geometry and elastic material: real parts with imperfections usually buckle at a lower load.";

/// Linear buckling results: the always-shown caution, the BLF₁ headline, the stress it stands for
/// against the yield strength, the clickable load-factor table and the shared animation bar.
fn show_buckling_results(st: &mut State, ui: &mut egui::Ui, buckling: &WireBucklingSummary, value_color: Color32) {
    let t = Tokens::get();
    let warning = if buckling.conservative_warning.trim().is_empty() { BUCKLING_CONSERVATIVE_NOTE } else { buckling.conservative_warning.as_str() };
    egui::Frame::new()
        .fill(t.warning.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, t.warning))
        .corner_radius(t.radius_sm)
        .inner_margin(t.space_6)
        .show(ui, |ui| {
            ui.label(RichText::new("Upper bound, not a safe load").strong().size(t.font_small).color(t.warning));
            ui.add(egui::Label::new(RichText::new(warning).size(t.font_small).color(t.text)).wrap());
        });
    ui.add_space(t.space_2);
    match buckling.modes.first() {
        Some(first) => {
            let limited = buckling.limited_by_yielding(first.load_factor);
            let color = load_factor_color(limited);
            ui.label(RichText::new(format!("Critical BLF₁ = {}", fmt_value(first.load_factor as f32))).strong().color(color));
            if limited < first.load_factor {
                let text = format!("With yielding: about {}", fmt_value(limited as f32));
                ui.add(egui::Label::new(RichText::new(text).size(t.font_small).strong().color(color)).wrap());
            }
            if let Some(stress) = buckling.critical_stress_pa {
                let mpa = fmt_value((stress * 1e-6) as f32);
                let text = match buckling.critical_stress_to_yield {
                    Some(ratio) => format!("Stress where it buckles: {mpa} MPa ({:.0}% of yield)", 100.0 * ratio),
                    None => format!("Stress where it buckles: {mpa} MPa"),
                };
                ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(value_color)).wrap());
            }
            if !first.load_factor.is_finite() || first.load_factor <= 1.0 {
                ui.add(egui::Label::new(RichText::new("Buckles at or below the applied preload (λ ≤ 1).").size(t.font_small).color(t.error)).wrap());
            }
        }
        None => {
            ui.add(
                egui::Label::new(
                    RichText::new("No positive buckling load factor: the loads do not buckle the part (for example tension or pressure inside).")
                        .size(t.font_small)
                        .color(value_color),
                )
                .wrap(),
            );
        }
    }
    if !buckling.negative_load_factors.is_empty() {
        let list: Vec<String> = buckling.negative_load_factors.iter().map(|l| fmt_value(*l as f32)).collect();
        ui.add(
            egui::Label::new(RichText::new(format!("Reversed loads would buckle at λ = {}", list.join(", "))).size(t.font_small).color(t.text_dim))
                .wrap(),
        )
        .backing_on_hover_text("Negative load factors: the part buckles if the loads are reversed, at that magnitude");
    }
    if buckling.modes.is_empty() {
        return;
    }

    let active = st.active_frame().idx;
    let mut pick: Option<usize> = None;
    egui::Grid::new("fx_fea_buckling_mode_table").num_columns(2).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        for head in ["Mode", "Load Factor (λ)"] {
            ui.label(RichText::new(head).size(t.font_small).strong().color(t.text_dim));
        }
        ui.end_row();
        for (i, m) in buckling.modes.iter().enumerate() {
            if ui
                .selectable_label(i == active, RichText::new(m.mode_number.to_string()).size(t.font_small))
                .backing_on_hover_text("Show this buckling mode shape")
                .clicked()
            {
                pick = Some(i);
            }
            let color = load_factor_color(buckling.limited_by_yielding(m.load_factor));
            let text = RichText::new(fmt_value(m.load_factor as f32)).size(t.font_small).color(color);
            if ui.selectable_label(i == active, text).clicked() {
                pick = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = pick {
        st.set_active_mode(i);
    }
    if st.mode_frame_count() == 0 {
        return;
    }
    let title = buckling.modes.get(st.active_frame().idx).map(|m| format!("Mode {} · λ = {}", m.mode_number, fmt_value(m.load_factor as f32)));
    show_animation_bar(st, ui, title);
}

/// Play / Pause, speed chips and the phase slider (which works while paused), under `title`.
fn show_animation_bar(st: &mut State, ui: &mut egui::Ui, title: Option<String>) {
    let t = Tokens::get();
    if let Some(title) = title {
        ui.label(RichText::new(title).size(t.font_small).strong().color(t.text));
    }
    ui.horizontal_wrapped(|ui| {
        let (label, tip) = if st.anim_playing { ("Pause", "Hold the mode shape where it is") } else { ("Play", "Animate the mode shape") };
        if ui.button(label).backing_on_hover_text(tip).clicked() {
            st.set_anim_playing(!st.anim_playing);
            ui.ctx().request_repaint();
        }
        for (text, k) in SPEED_CHOICES {
            let speed = crate::DEFAULT_ANIM_SPEED_HZ * k;
            let on = (st.anim_speed_hz - speed).abs() < 1e-4;
            if ui.selectable_label(on, RichText::new(text).size(t.font_small)).backing_on_hover_text("Animation speed").clicked() {
                st.anim_speed_hz = speed;
            }
        }
    });
    let mut deg = f64::from(st.anim_phase) * 360.0;
    let slider_opts = Slider { format: format_deg, ..Default::default() };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Phase:").size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::slider(ui, &mut deg, 0.0..=360.0, slider_opts).changed() && deg.is_finite() {
            st.set_anim_phase((deg / 360.0) as f32);
        }
    });
}

/// Play / Pause, speed chips and the load slider of a static or thermal stress result: the load
/// ramps from none to full (`0.5 (1 - cos phase)`) and back while playing.
fn show_load_ramp_bar(st: &mut State, ui: &mut egui::Ui) {
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        let (label, tip) =
            if st.anim_playing { ("Pause", "Hold the load where it is") } else { ("Play", "Ramp the load from none to full and back") };
        if ui.button(label).backing_on_hover_text(tip).clicked() {
            st.set_anim_playing(!st.anim_playing);
            ui.ctx().request_repaint();
        }
        for (text, k) in SPEED_CHOICES {
            let speed = crate::DEFAULT_ANIM_SPEED_HZ * k;
            let on = (st.anim_speed_hz - speed).abs() < 1e-4;
            if ui.selectable_label(on, RichText::new(text).size(t.font_small)).backing_on_hover_text("Animation speed").clicked() {
                st.anim_speed_hz = speed;
            }
        }
        let pct = crate::load_ramp(st.anim_phase) * 100.0;
        ui.label(RichText::new(format!("Load {pct:.0}%")).size(t.font_small).color(t.text_dim));
    });
    let mut deg = f64::from(st.anim_phase) * 360.0;
    let slider_opts = Slider { format: format_deg, ..Default::default() };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Phase:").size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::slider(ui, &mut deg, 0.0..=360.0, slider_opts).changed() && deg.is_finite() {
            st.set_anim_phase((deg / 360.0) as f32);
        }
    });
}

/// The nonlinear static results card: convergence, the largest plastic strain, the contact
/// pairs' table, the load–displacement curve and (when `scrub`) the increment scrubber.
fn show_nonlinear_results(st: &mut State, ui: &mut egui::Ui, nl: &WireNonlinearSummary, target: f64, value_color: Color32, scrub: bool) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Nonlinear Static").strong().size(t.font_small).color(t.text));
    for (text, warn) in nonlinear_result_lines_at(nl, target) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    if !nl.contacts.is_empty() {
        egui::Grid::new("fx_fea_contact_table").num_columns(4).spacing([t.space_6, t.space_2]).striped(true).show(ui, |ui| {
            for head in ["Name", "Closed", "Pressure MPa", "Force N"] {
                ui.label(RichText::new(head).size(t.font_small).strong().color(t.text_dim));
            }
            ui.end_row();
            for row in contact_table_rows(nl) {
                for cell in row {
                    ui.label(RichText::new(cell).size(t.font_small).color(value_color));
                }
                ui.end_row();
            }
        });
    }
    if nl.history.is_empty() {
        return;
    }
    let selected = st.active_history_index();
    draw_load_curve(ui, &nl.history, selected);
    if scrub {
        show_increment_bar(st, ui, &nl.history);
    }
}

/// The nonlinear results' text lines and whether each is a warning: convergence (with the load
/// reached when short of the full load) and the largest plastic strain.
#[must_use]
pub fn nonlinear_result_lines(nl: &WireNonlinearSummary) -> Vec<(String, bool)> {
    nonlinear_result_lines_at(nl, 1.0)
}

fn nonlinear_result_lines_at(nl: &WireNonlinearSummary, target: f64) -> Vec<(String, bool)> {
    let reached = nl.final_load_factor;
    let matched = fx_engine_fea::sweep::load_factor_matches(reached, target);
    let summary = if matched {
        format!("Converged: {} increments ({} iters, {} cutbacks)", nl.converged_increments, nl.total_iterations, nl.cutbacks)
    } else {
        format!("Load target missed after {} converged increments.", nl.converged_increments)
    };
    let mut lines = vec![(summary, !matched)];
    if !matched && reached.is_finite() {
        let line = if target == 1.0 && reached < target {
            format!("Stopped at {:.0}% of the full load (λ = {:.3})", reached * 100.0, reached)
        } else {
            format!("Reached λ = {} of the requested λ = {}.", fmt_num(reached), fmt_num(target))
        };
        lines.push((line, true));
    }
    let peeq = if nl.max_plastic_strain.is_finite() { nl.max_plastic_strain.max(0.0) } else { 0.0 };
    let elastic = if peeq > 0.0 { "" } else { " (elastic)" };
    lines.push((format!("Max Plastic Strain: {:.2}%{elastic}", peeq * 100.0), false));
    if !nl.nonlinear_geometry {
        lines.push(("Small deformation (large deformation off)".to_owned(), false));
    }
    lines
}

/// The contact table's rows: name, closed nodes of all, peak pressure (MPa) and normal force (N).
#[must_use]
pub fn contact_table_rows(nl: &WireNonlinearSummary) -> Vec<[String; 4]> {
    nl.contacts
        .iter()
        .map(|c| {
            let total = c.closed_nodes.saturating_add(c.open_nodes);
            [c.name.clone(), format!("{}/{}", c.closed_nodes, total), fmt_num(c.max_pressure_pa * 1e-6), fmt_num(c.normal_force_n)]
        })
        .collect()
}

/// Size of the inline load–displacement chart (points).
pub const LOAD_CURVE_SIZE: Vec2 = Vec2::new(240.0, 110.0);
/// Inner margin of the chart's plot area (points).
const LOAD_CURVE_PAD: f32 = 14.0;

/// The load–displacement curve's points inside `rect`: the unloaded origin, then one per
/// converged increment (X = max displacement, Y = load factor λ, rising upwards). Non-finite
/// values sit at zero.
#[must_use]
pub fn load_curve_points(history: &[WireIncrementPoint], rect: Rect) -> Vec<egui::Pos2> {
    let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let x_max = history.iter().map(|p| finite(p.max_displacement_m)).fold(0.0, f64::max);
    let y_max = history.iter().map(|p| finite(p.load_factor)).fold(1.0, f64::max);
    let x_span = if x_max > 0.0 { x_max } else { 1.0 };
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let at = |d: f64, lambda: f64| {
        let fx = (finite(d) / x_span) as f32;
        let fy = (finite(lambda) / y_max) as f32;
        pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
    };
    std::iter::once(at(0.0, 0.0)).chain(history.iter().map(|p| at(p.max_displacement_m, p.load_factor))).collect()
}

/// The inline load–displacement chart (theme colours only): axes, the curve with a dot per
/// increment, and the shown increment's dot highlighted.
fn draw_load_curve(ui: &mut egui::Ui, history: &[WireIncrementPoint], selected: Option<usize>) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(LOAD_CURVE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let points = load_curve_points(history, rect);
    painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, t.accent)));
    for p in points.iter().skip(1) {
        painter.circle_filled(*p, 1.8, t.accent);
    }
    if let Some(p) = selected.and_then(|i| points.get(i + 1)) {
        painter.circle_filled(*p, 4.0, t.warning);
        painter.circle_stroke(*p, 4.0, Stroke::new(1.0, t.text));
    }
    let small = egui::FontId::proportional(t.font_small);
    let x_max_mm = history.iter().map(|p| p.max_displacement_m).filter(|v| v.is_finite()).fold(0.0, f64::max) * 1e3;
    painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, "λ", small.clone(), t.text_dim);
    painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("{} mm", fmt_num(x_max_mm)), small, t.text_dim);
    resp.backing_on_hover_text("Load factor λ against the largest displacement, one dot per converged increment");
}

/// The increment scrubber of a nonlinear result: Play / Pause, speed chips, the load factor
/// reached, and a slider over the converged increments (the final one by default).
fn show_increment_bar(st: &mut State, ui: &mut egui::Ui, history: &[WireIncrementPoint]) {
    let t = Tokens::get();
    let frames = st.increment_frame_count();
    if frames == 0 {
        return;
    }
    let idx = st.active_increment_idx();
    let point = st.active_history_index();
    ui.horizontal_wrapped(|ui| {
        if frames > 1 {
            let (label, tip) =
                if st.anim_playing { ("Pause", "Hold the increment shown") } else { ("Play", "Step through the converged load increments") };
            if ui.button(label).backing_on_hover_text(tip).clicked() {
                st.set_anim_playing(!st.anim_playing);
                ui.ctx().request_repaint();
            }
            for (text, k) in SPEED_CHOICES {
                let speed = crate::DEFAULT_ANIM_SPEED_HZ * k;
                let on = (st.anim_speed_hz - speed).abs() < 1e-4;
                if ui.selectable_label(on, RichText::new(text).size(t.font_small)).backing_on_hover_text("Playback speed").clicked() {
                    st.anim_speed_hz = speed;
                }
            }
        }
        let lambda = point.and_then(|i| history.get(i)).map_or(f64::NAN, |p| p.load_factor);
        ui.label(RichText::new(increment_label(idx, frames, lambda)).size(t.font_small).color(t.text_dim));
    });
    if frames < 2 {
        return;
    }
    let mut step = (idx + 1) as f64;
    let slider_opts = Slider { format: format_increment, ..Default::default() };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Increment:").size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::slider(ui, &mut step, 1.0..=frames as f64, slider_opts).changed() && step.is_finite() {
            st.set_anim_playing(false);
            st.set_active_increment((step.round().max(1.0) as usize).saturating_sub(1));
        }
    });
}

/// The scrubber's label: the increment shown of all and the load factor λ it reached.
#[must_use]
pub fn increment_label(idx: usize, frames: usize, lambda: f64) -> String {
    let lambda = if lambda.is_finite() { format!("{lambda:.3}") } else { "—".to_owned() };
    format!("Increment {}/{frames}  λ = {lambda}", idx + 1)
}

fn format_increment(v: f64) -> String {
    format!("{:.0}", v.round())
}

/// What a frame series' frames stand for: saved times of a transient thermal solve, or swept
/// frequencies of a harmonic solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepKind {
    /// Frames labelled `t = … s`.
    Time,
    /// Frames labelled `… Hz`.
    Frequency,
    /// Density layouts of a topology optimization, one per iteration (frame 0: the uniform start).
    Iteration,
    /// Output times of a drop test, shown in milliseconds.
    DropTime,
}

/// The time (s) or frequency (Hz) frame `idx` of `sf` stands for: the frame's exact value, or
/// (an older result) what its label names.
#[must_use]
pub fn frame_value(sf: &WireSurfaceField, idx: usize) -> Option<f64> {
    sf.frames.get(idx).and_then(fx_engine_fea::export_vtu::frame_series_value)
}

/// The sweep scrubber's label: `Frame 3/32  t = 120 s` or `Frame 3/32  f = 250 Hz`.
#[must_use]
pub fn sweep_label(kind: SweepKind, idx: usize, frames: usize, value: Option<f64>) -> String {
    let v = value.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), fmt_num);
    match kind {
        SweepKind::Time => format!("Frame {}/{frames}  t = {v} s", idx + 1),
        SweepKind::Frequency => format!("Frame {}/{frames}  f = {v} Hz", idx + 1),
        SweepKind::Iteration => match value.filter(|v| v.is_finite() && *v >= 0.0).map(|v| v.round() as u64) {
            Some(0) => format!("Frame {}/{frames}  uniform start", idx + 1),
            Some(it) => format!("Frame {}/{frames}  (iter {it})", idx + 1),
            // Without its iteration the frame index is not one: say only which frame it is.
            None if idx == 0 => format!("Frame 1/{frames}  uniform start"),
            None => format!("Frame {}/{frames}", idx + 1),
        },
        SweepKind::DropTime => format!("Frame {}/{frames}  t = {v} ms", idx + 1),
    }
}

/// A topology frame's scrubber label from the worker's own frame label (`"iter 24"`,
/// `"iter = 24"` or `"final"`): `Frame 5/9  (iter 24)`, `Frame 9/9  (final)`, and the first
/// layout `Frame 1/9  uniform start`.
#[must_use]
pub fn iteration_label(idx: usize, frames: usize, label: Option<&str>) -> String {
    let label = label.map(str::trim).unwrap_or_default();
    if label.eq_ignore_ascii_case("final") {
        return format!("Frame {}/{frames}  (final)", idx + 1);
    }
    let number = label.strip_prefix("iter").map(|rest| rest.trim_start().trim_start_matches('=').trim());
    let value = number.and_then(|n| n.parse::<f64>().ok());
    sweep_label(SweepKind::Iteration, idx, frames, value)
}

/// The transient results card's lines: the simulated span and step count, the start
/// temperature, and the temperature range over the whole span.
#[must_use]
pub fn transient_result_lines(tr: &WireTransientThermalSummary) -> Vec<String> {
    let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
    let range = |lo: f64, hi: f64| format!("{} … {}", fmt_temperature(lo as f32), fmt_temperature(hi as f32));
    // The time step as asked and, when the solver evened it to equal steps, as it was taken.
    let (requested, solved) = fx_engine_fea::report_html::transient_time_steps(tr);
    let step = match solved {
        Some(solved) if (solved - requested).abs() > 1e-9 * requested.abs().max(solved.abs()) => {
            format!("dt {} s, evened to {} s", num(requested), num(solved))
        }
        _ => format!("dt {} s", num(requested)),
    };
    let mut lines = vec![
        format!("Time: 0 … {} s, {} steps ({step})", num(tr.end_time_s), tr.step_count),
        format!("Start: {}", fmt_temperature(tr.initial_temp_c as f32)),
    ];
    // The summary's range is the end time's; the range over every saved time only when the
    // worker reports it (never claimed for an older result).
    if let Some((lo, hi)) = tr.overall_min_temperature_c.zip(tr.overall_max_temperature_c) {
        lines.push(format!("Temperature (all saved times): {}", range(lo, hi)));
    }
    lines.push(format!("Temperature (end time): {}", range(tr.min_temperature_c, tr.max_temperature_c)));
    lines
}

/// The transient thermal results card: its lines, the temperature–time chart (with the shown
/// frame's time) and (when `scrub`) the time scrubber.
fn show_transient_results(st: &mut State, ui: &mut egui::Ui, tr: &WireTransientThermalSummary, value_color: Color32, sf: Option<&WireSurfaceField>) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Transient Thermal").strong().size(t.font_small).color(t.text));
    for line in transient_result_lines(tr) {
        ui.label(RichText::new(line).size(t.font_small).color(value_color));
    }
    let cursor = sf.and_then(|sf| frame_value(sf, st.active_increment_idx()));
    if !tr.history.is_empty() {
        draw_temperature_chart(ui, &tr.history, cursor);
    }
    if let Some(sf) = sf {
        show_sweep_bar(st, ui, sf, SweepKind::Time);
    }
    ui.label(RichText::new("At the end time:").size(t.font_small).color(t.text_dim));
}

/// The topology results card's lines and whether each is a warning: the kept volume against
/// its target, the compliance from the uniform start to the final layout (and the stiffness
/// gained), whether the iterations converged, the settings used, and the final shape solved as a
/// plain part (or that it could not be).
#[must_use]
pub fn topology_result_lines(topo: &WireTopologySummary) -> Vec<(String, bool)> {
    let pct = |v: f64| if v.is_finite() { format!("{:.1}%", v * 100.0) } else { "—".to_owned() };
    let joules = |v: f64| if v.is_finite() { format!("{v:.3e} J") } else { "—".to_owned() };
    let mut lines = vec![(
        format!("Volume kept: {} (target {})", pct(topo.volume_fraction_achieved), pct(topo.volume_fraction_target)),
        !(topo.volume_fraction_achieved.is_finite() && (topo.volume_fraction_achieved - topo.volume_fraction_target).abs() <= 0.02),
    )];
    let gain = topo.stiffness_gain_pct().map_or_else(String::new, |g| format!(" (stiffness {}{:.0}%)", if g >= 0.0 { "+" } else { "" }, g));
    lines.push((format!("Compliance: {} → {}{gain}", joules(topo.compliance_initial_j), joules(topo.compliance_final_j)), false));
    if topo.converged {
        lines.push((format!("Converged after {} iterations", topo.iterations), false));
    } else if topo.iterations < fx_engine_fea::MAX_TOPOLOGY_ITERATIONS {
        lines.push((format!("Stopped at {} iterations before converging: allow more iterations", topo.iterations), true));
    } else {
        lines.push((format!("Stopped at {} iterations before settling: judge it by the final shape", topo.iterations), true));
    }
    let filter = if topo.filter_radius_m.is_finite() && topo.filter_radius_m > 0.0 {
        format!("{} mm", fmt_num(topo.filter_radius_m * 1e3))
    } else {
        "auto".to_owned()
    };
    lines.push((format!("Penalty p = {}, filter {filter}", fmt_num(topo.penalty)), false));
    if let Some(grey) = topo.grey_measure.filter(|g| g.is_finite()) {
        match topo.projection_beta.filter(|b| b.is_finite()) {
            Some(beta) if grey > TOPOLOGY_GREY_WARN => {
                lines.push((format!("Grey material: {} (crisp edges, β = {}): allow more iterations", pct(grey), fmt_num(beta)), true))
            }
            Some(beta) => lines.push((format!("Grey material: {} (crisp edges, β = {})", pct(grey), fmt_num(beta)), false)),
            None => lines.push((format!("Grey material: {}", pct(grey)), false)),
        }
    }
    if let Some(shape) = &topo.final_shape {
        let moves = if shape.max_displacement_m.is_finite() { fmt_num(shape.max_displacement_m * 1e3) } else { "—".to_owned() };
        lines.push((format!("Final shape alone: {} of the volume, moves up to {moves} mm", pct(shape.volume_fraction)), false));
        if let Some(ratio) = topo.shape_stiffness_ratio() {
            lines.push((format!("Final shape: {} of the stiffness of the whole part", pct(ratio)), false));
        }
    } else if topo.compliance_solid_j.is_some() {
        lines.push(("The final shape could not be checked: see the warnings".to_owned(), true));
    }
    lines
}

/// Grey measure above which a crisp-edged layout's card warns (10%): a finished projection
/// leaves a few percent.
pub const TOPOLOGY_GREY_WARN: f64 = 0.10;

/// Size of the compliance sparkline (points).
pub const SPARKLINE_SIZE: Vec2 = Vec2::new(240.0, 48.0);
/// Inner margin of the sparkline's plot area (points).
const SPARKLINE_PAD: f32 = 6.0;

/// The compliance sparkline's points inside `rect`, one per finite history value (X = iteration,
/// Y = compliance from its smallest to its largest, rising upwards).
#[must_use]
pub fn sparkline_points(history: &[f64], rect: Rect) -> Vec<egui::Pos2> {
    let finite: Vec<(usize, f64)> = history.iter().copied().enumerate().filter(|(_, v)| v.is_finite()).collect();
    let (lo, hi) = chart_range(finite.iter().map(|(_, v)| *v));
    let plot = rect.shrink(SPARKLINE_PAD);
    let last = history.len().saturating_sub(1).max(1) as f32;
    finite
        .iter()
        .map(|(i, v)| {
            let fx = if history.len() < 2 { 0.5 } else { *i as f32 / last };
            let fy = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
            pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
        })
        .collect()
}

/// The compliance sparkline (theme colours only), with a dot on the iteration of the frame shown.
fn draw_compliance_sparkline(ui: &mut egui::Ui, history: &[f64], shown_iteration: Option<usize>) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(SPARKLINE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let points = sparkline_points(history, rect);
    if points.len() > 1 {
        painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, t.accent)));
    }
    let finite_before = |k: usize| history.iter().take(k).filter(|v| v.is_finite()).count();
    if let Some(p) = shown_iteration.filter(|k| history.get(*k).is_some_and(|v| v.is_finite())).and_then(|k| points.get(finite_before(k))) {
        painter.circle_filled(*p, 2.8, t.text);
    }
    resp.backing_on_hover_text(
        "Compliance (lower is stiffer) at each iteration. Early iterations can read low, because partly dense \
            material counts as stiffer until the edges are sharpened. The dot marks the layout shown.",
    );
}

/// The topology results card: its lines, the compliance sparkline and the iteration scrubber.
fn show_topology_results(st: &mut State, ui: &mut egui::Ui, topo: &WireTopologySummary, value_color: Color32, sf: Option<&WireSurfaceField>) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Topology Optimization").strong().size(t.font_small).color(t.text));
    for (text, warn) in topology_result_lines(topo) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    if !topo.compliance_history_j.is_empty() {
        // Frame k is the layout after iteration k (frame 0 the uniform start): history point k - 1.
        let shown = sf.map(|_| st.active_increment_idx()).and_then(|k| k.checked_sub(1));
        draw_compliance_sparkline(ui, &topo.compliance_history_j, shown);
    }
    if let Some(sf) = sf {
        show_sweep_bar(st, ui, sf, SweepKind::Iteration);
    }
    let has_volume = st.last_result.as_ref().is_some_and(|r| r.volume_field.is_some());
    let exporting_stl = st.is_exporting_kind(ExportKind::Stl);
    let threshold = crate::stl_export_threshold(st);
    let tip = format!("Save the material at density ρ >= {threshold:.2} as a closed STL in millimetres, to remodel or print");
    ui.horizontal(|ui| {
        if ui.add_enabled(has_volume && !exporting_stl, egui::Button::new("Export Sculpted STL")).backing_on_hover_text(tip).clicked() {
            // The outcome (path and triangle count, or why not) lands in the export notice.
            let _ = crate::export_stl_selected(st);
            ui.ctx().request_repaint();
        }
        if exporting_stl {
            ui.spinner();
            ui.label(RichText::new(ExportKind::Stl.progress_label()).size(t.font_small).color(t.text_dim));
        }
    });
    let warnings = st.last_result.as_ref().map_or(&[][..], |r| &r.summary.warnings);
    if let Some(why) = fx_engine_fea::export_iso::unchecked_shape_warning(topo, threshold, warnings) {
        warning_text(ui, &why);
    }
    hint(ui, "A concept layout for redesign, not a checked part: model it in CAD and solve it.");
}

/// The harmonic results card's lines and whether each is a warning: the sweep, the resonance
/// peak and its phase.
#[must_use]
pub fn harmonic_result_lines(h: &WireHarmonicSummary) -> Vec<(String, bool)> {
    let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
    let zeta = if h.damping_ratio.is_finite() { format!("{:.1}%", h.damping_ratio * 100.0) } else { "—".to_owned() };
    let mut lines = vec![(format!("Sweep: {} … {} Hz, {} points, ζ = {zeta}", num(h.start_hz), num(h.stop_hz), h.sweep.len()), false)];
    lines.push((format!("Peak: {} mm at {} Hz", num(h.peak_amplitude_m * 1e3), num(h.peak_frequency_hz)), false));
    if let Some(p) = h.peak_index().and_then(|i| h.sweep.get(i)) {
        lines.push((format!("Phase at peak: {}°", num(p.phase_deg)), false));
    }
    let edge = h.peak_index().is_some_and(|i| h.sweep.len() > 2 && (i == 0 || i + 1 == h.sweep.len()));
    if edge {
        lines.push(("The peak is at the end of the sweep: a resonance may lie outside it".to_owned(), true));
    }
    lines
}

/// The harmonic results card: its lines, the frequency response chart (with the shown frame's
/// frequency) and (when `sf`) the frequency scrubber.
fn show_harmonic_results(st: &mut State, ui: &mut egui::Ui, h: &WireHarmonicSummary, value_color: Color32, sf: Option<&WireSurfaceField>) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Harmonic Response").strong().size(t.font_small).color(t.text));
    for (text, warn) in harmonic_result_lines(h) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    let active_hz = sf.and_then(|sf| frame_value(sf, st.active_increment_idx()));
    if !h.sweep.is_empty() {
        draw_frf_chart(ui, h, active_hz);
    }
    if let Some(sf) = sf {
        show_sweep_bar(st, ui, sf, SweepKind::Frequency);
    }
}

/// Energy balance error above which the drop test card warns (5%, as the report).
pub const DROP_ENERGY_WARN_REL: f64 = fx_engine_fea::converge::DROP_ENERGY_BALANCE_WARN;

/// The drop test card's lines and whether each is a warning: the peak stress (and when), the
/// peak deceleration, contact force and displacement, the energy balance, the launch speed, the
/// observed impact speed (or `"No floor contact"` when no floor contact occurred), and the
/// explicit steps taken.
#[must_use]
pub fn drop_result_lines(d: &fx_fea_types::WireDropSummary) -> Vec<(String, bool)> {
    let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
    let at = d.peak_stress_index().and_then(|i| d.history.get(i)).map_or_else(String::new, |p| format!(" at t = {} ms", num(p.time_s * 1e3)));
    let balance = d.energy_balance_rel;
    let valid_balance = balance.is_finite() && balance >= 0.0;
    let off = !valid_balance || balance > DROP_ENERGY_WARN_REL;
    let pct = if valid_balance { format!("{:.1}%", balance * 100.0) } else { "—".to_owned() };
    let mut lines = vec![
        (format!("Peak Stress: {} MPa{at}", num(d.peak_von_mises_pa * 1e-6)), false),
        (format!("Peak Decel: {} g", num(d.peak_deceleration_g)), false),
        (format!("Peak window-averaged contact force {} N", num(d.peak_contact_force_n)), false),
        (format!("Peak Displacement: {} mm", num(d.peak_displacement_m * 1e3)), false),
        (format!("Energy Balance: {pct}"), off),
    ];
    if off && valid_balance {
        lines.push(("Energy drifted by more than 5%: refine the mesh or lower the time-step fraction".to_owned(), true));
    }
    let launch = d.launch_speed_m_s.unwrap_or(d.impact_velocity_m_s);
    lines.push((format!("Launch speed: {} m/s", num(launch)), false));
    let contact_line = if !d.floor_contact_detected {
        ("Observed impact speed: No floor contact".to_owned(), true)
    } else if let Some(obs) = d.observed_impact_speed_m_s.filter(|v| v.is_finite()) {
        (format!("Observed impact speed: {} m/s", num(obs)), false)
    } else {
        ("Observed impact speed unavailable".to_owned(), true)
    };
    lines.push(contact_line);
    lines.push((format!("Simulated: {} ms in {} steps", num(d.duration_s * 1e3), d.increments), false));
    lines
}

/// The drop test results card: its lines, the energy and stress chart (with the shown frame's
/// time) and (when `sf`) the time scrubber.
fn show_drop_results(st: &mut State, ui: &mut egui::Ui, d: &fx_fea_types::WireDropSummary, value_color: Color32, sf: Option<&WireSurfaceField>) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Drop Test").strong().size(t.font_small).color(t.text));
    for (text, warn) in drop_result_lines(d) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    if !d.history.is_empty() {
        let cursor = sf.and_then(|_| st.active_drop_history_index()).and_then(|i| d.history.get(i)).map(|p| p.time_s);
        draw_drop_chart(ui, &d.history, cursor);
    }
    if let Some(sf) = sf {
        show_sweep_bar(st, ui, sf, SweepKind::DropTime);
    }
}

/// The drop test chart's three lines inside `rect`, over time: kinetic and internal energy (one
/// shared scale from zero) and the peak von Mises stress (its own scale from zero). Points with
/// a non-finite value are left out.
#[must_use]
pub fn drop_chart_points(history: &[fx_fea_types::WireDropHistoryPoint], rect: Rect) -> [Vec<egui::Pos2>; 3] {
    let (t0, t1) = chart_range(history.iter().map(|p| p.time_s));
    let top = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let e_hi = history.iter().flat_map(|p| [top(p.kinetic_energy_j), top(p.internal_energy_j)]).fold(0.0, f64::max);
    let s_hi = history.iter().map(|p| top(p.max_von_mises_pa)).fold(0.0, f64::max);
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let line = |pick: fn(&fx_fea_types::WireDropHistoryPoint) -> f64, hi: f64| {
        let span = if hi > 0.0 { hi } else { 1.0 };
        history
            .iter()
            .filter(|p| p.time_s.is_finite() && pick(p).is_finite())
            .map(|p| {
                let fx = ((p.time_s - t0) / (t1 - t0)).clamp(0.0, 1.0) as f32;
                let fy = (pick(p) / span).clamp(0.0, 1.0) as f32;
                pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
            })
            .collect::<Vec<_>>()
    };
    [line(|p| p.kinetic_energy_j, e_hi), line(|p| p.internal_energy_j, e_hi), line(|p| p.max_von_mises_pa, s_hi)]
}

/// The inline drop test chart (theme colours only): kinetic energy (accent), internal energy
/// (warning), the peak stress (text) and a vertical cursor at the shown frame's time.
fn draw_drop_chart(ui: &mut egui::Ui, history: &[fx_fea_types::WireDropHistoryPoint], cursor_time_s: Option<f64>) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(LOAD_CURVE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let [kinetic, internal, stress] = drop_chart_points(history, rect);
    for (points, colour) in [(kinetic, t.accent), (internal, t.warning), (stress, t.text)] {
        if points.len() > 1 {
            painter.add(egui::Shape::line(points, Stroke::new(1.5, colour)));
        }
    }
    if let Some(time) = cursor_time_s.filter(|v| v.is_finite()) {
        let (t0, t1) = chart_range(history.iter().map(|p| p.time_s));
        let x = plot.left() + ((time - t0) / (t1 - t0)).clamp(0.0, 1.0) as f32 * plot.width();
        painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, t.text_dim));
    }
    resp.backing_on_hover_text(
        "Over time: kinetic and internal (strain) energy on one scale, the peak stress on its own; the line marks the frame shown",
    );
    ui.horizontal_wrapped(|ui| {
        for (label, colour) in [("— Kinetic", t.accent), ("— Internal", t.warning), ("— Stress", t.text)] {
            ui.label(RichText::new(label).size(t.font_small).color(colour));
        }
    });
}

/// The random vibration card's lines and whether each is a warning: the input RMS, the modes
/// combined, the 1σ and 3σ displacement and stress, and the solved 3σ safety factor
/// (a warning below one).
#[must_use]
pub fn psd_result_lines(p: &fx_fea_types::WirePsdSummary, safety_factor: Option<f64>) -> Vec<(String, bool)> {
    let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
    let mut lines = vec![
        (format!("Input RMS: {} g", num(p.input_rms_g)), false),
        (format!("Modes Used: {}", p.modes_used), false),
        (format!("1σ RMS: {} mm, {} MPa", num(p.max_disp_1sigma_m * 1e3), num(p.max_von_mises_1sigma_pa * 1e-6)), false),
        (format!("3σ Peak: {} mm, {} MPa", num(p.max_disp_3sigma_m * 1e3), num(p.max_von_mises_3sigma_pa * 1e-6)), false),
    ];
    if let Some(sf) = safety_factor.filter(|v| v.is_finite() && *v > 0.0) {
        lines.push((format!("3σ Safety Factor: {}", num(sf)), sf < 1.0));
    }
    if p.modes_used == 0 {
        lines.push(("No mode lies in the PSD's band: widen the table or ask for more modes".to_owned(), true));
    }
    lines
}

/// Report the criterion the solver actually checked. A settled time average can
/// coexist with a changing wake, and an older record might omit the criterion.
#[must_use]
pub fn cfd_steady_badge(c: &WireCfdSummary) -> (&'static str, bool) {
    match (c.steady_converged, c.time_averaged()) {
        (false, _) => ("Not converged", true),
        (true, Some(true)) => ("Mean converged", false),
        (true, Some(false)) => ("Steady", false),
        (true, None) => ("Converged", false),
    }
}

/// The CFD results card's lines, each with whether it warns: the convergence status, the largest
/// residual (when the worker reports one), drag, transverse force magnitude, signed forces, pressure drop ΔP, peak speed,
/// Reynolds number, the grid, and with conjugate heat transfer the overall temperature range and
/// the solid's peak temperature. New solves couple the heat transfer with the fluid's real
/// conductivity (no [`WireCfdSummary::fluid_conductivity_factor`]), so the solid temperature is a
/// plain line. Only an older cached result whose fluid conductivity was raised (factor above 1,
/// [`WireCfdSummary::solid_temperature_indicative`]) still marks it indicative only, as a warning.
#[must_use]
pub fn cfd_result_lines(c: &WireCfdSummary) -> Vec<(String, bool)> {
    let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
    let sci = |v: f64| if v.is_finite() { format!("{v:.1e}") } else { "—".to_owned() };
    let steps = c.steps_run.to_string();
    let status = match (c.steady_converged, c.time_averaged()) {
        (true, Some(true)) => format!("Time averages converged after {steps} steps"),
        (false, Some(true)) => format!("Time averages did not converge in {steps} steps"),
        (true, _) => format!("Converged after {steps} steps"),
        (false, _) => format!("Stopped after {steps} steps without converging"),
    };
    let mut lines = vec![(status, !c.steady_converged)];
    if let Some((record, worst)) = c.convergence.as_ref().and_then(|r| r.largest_residual().map(|x| (r, x))) {
        let mean = if record.averaged { "time-averaged " } else { "" };
        let tolerance = if record.tolerance.is_finite() { format!("{:.0e}", record.tolerance) } else { "—".to_owned() };
        lines.push((format!("Largest Residual: {} in the {mean}{} (tolerance {tolerance})", sci(worst.value), worst.quantity), !c.steady_converged));
        if let Some(steps) = record.force_interval_override() {
            lines.push((format!("Each comparison interval spans {steps} steps for force and {} for velocity.", record.window_steps), false));
        }
    }
    let [nx, ny, nz] = c.grid_dims;
    // Hundredths of a newton can mask large relative changes in small forces.
    let force = |n: f64| {
        if (1e-3..1.0).contains(&n.abs()) {
            format!("{n:.6}").trim_end_matches('0').to_owned()
        } else if n.abs() < 1e-3 && n != 0.0 {
            format!("{n:.3e}")
        } else {
            num(n)
        }
    };
    let [x, y, z] = c.total_force_n.map(force);
    lines.extend([
        (format!("Drag F_D: {} N", force(c.drag_force_n)), false),
        (format!("Transverse force magnitude {} N", force(c.lift_force_n)), false),
        (format!("Force (X, Y, Z) ({x}, {y}, {z}) N"), false),
        (format!("Pressure Drop ΔP: {} Pa", num(c.pressure_drop_pa)), false),
        (format!("Max Speed: {} m/s", num(c.max_velocity_m_s)), false),
        (format!("Reynolds Re: {}", num(c.reynolds_number)), false),
        (format!("Grid: {nx} × {ny} × {nz} cells ({} mm, {} in the fluid)", num(c.cell_size_m * 1e3), c.fluid_cells), false),
    ]);
    let model = match c.smagorinsky_enabled {
        Some(true) => "Subgrid model used — Smagorinsky (LES)",
        Some(false) => "No subgrid model used",
        None => "Subgrid model use unrecorded",
    };
    lines.push((model.to_owned(), false));
    if let (Some(lo), Some(hi)) = (c.min_temperature_c, c.max_temperature_c) {
        lines.push((format!("Fluid and solid {} – {} °C", num(lo), num(hi)), false));
    }
    if let Some(t) = c.max_solid_temperature_c {
        match c.fluid_conductivity_factor.filter(|_| c.solid_temperature_indicative()) {
            Some(f) => lines.push((
                format!(
                    "Max Solid T: {} °C (indicative only: the grid needed the fluid's conductivity raised {}×, so the part runs cooler than it would)",
                    num(t),
                    num(f)
                ),
                true,
            )),
            None => lines.push((format!("Max Solid T: {} °C", num(t)), false)),
        }
    }
    lines
}

fn cfd_convergence_tip(c: &WireCfdSummary) -> &'static str {
    match (c.steady_converged, c.time_averaged()) {
        (false, _) if c.steps_run >= u64::from(fx_engine_fea::CFD_STEPS_RANGE.1) => {
            "The run reached the maximum step count. Check the inlet and outlet boundary conditions and compare forces \
                and pressure drop on a finer grid."
        }
        (false, _) => "Increase Max Steps and check the results on a finer grid before using these forces.",
        (true, Some(true)) => "Time averages met the tolerance. The wake may still fluctuate.",
        (true, _) => "The monitored quantities met the convergence tolerance.",
    }
}

/// The CFD results summary card: the flow mode and [`cfd_steady_badge`], then
/// [`cfd_result_lines`].
fn show_cfd_results(ui: &mut egui::Ui, c: &WireCfdSummary, value_color: Color32) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    let (mode, _) = flow_mode_text(c.mode);
    let (badge, warn) = cfd_steady_badge(c);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("CFD Airflow · {mode}")).strong().size(t.font_small).color(t.text));
        let (fg, bg) = if warn { (t.warning, t.warning.gamma_multiply(0.18)) } else { (t.text_dim, t.panel_header) };
        draw_pill(ui, badge, fg, bg).backing_on_hover_text(cfd_convergence_tip(c));
    });
    for (text, warn) in cfd_result_lines(c) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
}

/// The random vibration results card: its lines, the 1σ RMS / 3σ Peak toggle (when `toggle`, the
/// frames are on screen) and the modal RMS bar chart.
fn show_psd_results(st: &mut State, ui: &mut egui::Ui, p: &fx_fea_types::WirePsdSummary, value_color: Color32, toggle: bool) {
    let t = Tokens::get();
    ui.add_space(t.space_2);
    ui.label(RichText::new("Random Vibration (PSD)").strong().size(t.font_small).color(t.text));
    let factor = match headline_safety_factor(st) {
        HeadlineSafetyFactor::Value(sf) => Some(sf),
        _ => None,
    };
    for (text, warn) in psd_result_lines(p, factor) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { value_color })).wrap());
    }
    if toggle && st.increment_frame_count() > fx_fea_types::PSD_FRAME_3SIGMA {
        let shown = st.active_increment_idx();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Show:").size(t.font_small).color(t.text_dim));
            for (frame, label, tip) in [
                (fx_fea_types::PSD_FRAME_1SIGMA, "1σ RMS", "The RMS response: exceeded about a third of the time"),
                (fx_fea_types::PSD_FRAME_3SIGMA, "3σ Peak", "Three times the RMS: exceeded about 0.3% of the time (the design value)"),
            ] {
                if ui.selectable_label(shown == frame, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).clicked() {
                    st.set_active_increment(frame);
                }
            }
        });
    }
    if !p.modal_rms.is_empty() {
        draw_modal_rms_chart(ui, p);
    }
}

/// The modal RMS chart's bars inside `rect`: one per combined mode, its height the mode's RMS
/// modal coordinate over the largest (a non-finite or negative value draws no bar).
#[must_use]
pub fn modal_rms_bars(modal_rms: &[f64], rect: Rect) -> Vec<Rect> {
    let n = modal_rms.len();
    if n == 0 {
        return Vec::new();
    }
    let hi = modal_rms.iter().copied().filter(|v| v.is_finite() && *v > 0.0).fold(0.0, f64::max);
    let plot = rect.shrink(SPARKLINE_PAD);
    let slot = plot.width() / n as f32;
    let width = (slot * 0.7).max(1.0);
    modal_rms
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite() && **v > 0.0 && hi > 0.0)
        .map(|(i, v)| {
            let h = (v / hi).clamp(0.0, 1.0) as f32 * plot.height();
            let left = plot.left() + slot * i as f32 + (slot - width) * 0.5;
            Rect::from_min_max(pos2(left, plot.bottom() - h), pos2(left + width, plot.bottom()))
        })
        .collect()
}

/// The inline modal RMS bar chart (theme colours only), with each bar's mode and frequency on
/// hover.
fn draw_modal_rms_chart(ui: &mut egui::Ui, p: &fx_fea_types::WirePsdSummary) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(SPARKLINE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    for bar in modal_rms_bars(&p.modal_rms, rect) {
        painter.rect_filled(bar, 1.0, t.accent);
    }
    let modes: Vec<String> = p
        .modal_frequencies_hz
        .iter()
        .zip(&p.modal_rms)
        .enumerate()
        .take(8)
        .map(|(i, (f, r))| {
            let num = |v: f64| if v.is_finite() { fmt_num(v) } else { "—".to_owned() };
            format!("Mode {}: {} Hz, RMS {}", i + 1, num(*f), num(*r))
        })
        .collect();
    let more = if p.modal_rms.len() > 8 { "\n…" } else { "" };
    resp.backing_on_hover_text(format!("Each mode's share of the response (RMS modal coordinate)\n{}{more}", modes.join("\n")));
}

/// The scrubber of a transient or harmonic result: Play / Pause, speed chips, (harmonic) the
/// Vibrate toggle, the frame's time or frequency, and a slider over the frames.
fn show_sweep_bar(st: &mut State, ui: &mut egui::Ui, sf: &WireSurfaceField, kind: SweepKind) {
    let t = Tokens::get();
    let frames = st.increment_frame_count();
    if frames == 0 {
        return;
    }
    let idx = st.active_increment_idx();
    let vibrate = kind == SweepKind::Frequency && st.harmonic_vibrate;
    ui.horizontal_wrapped(|ui| {
        if frames > 1 || vibrate {
            let tip = match (kind, vibrate) {
                (SweepKind::Time, _) => "Step through the saved times",
                (SweepKind::Frequency, false) => "Step through the swept frequencies",
                (SweepKind::Frequency, true) => "Swing the response shape at this frequency",
                (SweepKind::Iteration, _) => "Step through the layouts, iteration by iteration",
                (SweepKind::DropTime, _) => "Play the impact, frame by frame",
            };
            let (label, tip) = if st.anim_playing { ("Pause", "Hold the frame shown") } else { ("Play", tip) };
            if ui.button(label).backing_on_hover_text(tip).clicked() {
                st.set_anim_playing(!st.anim_playing);
                ui.ctx().request_repaint();
            }
            for (text, k) in SPEED_CHOICES {
                let speed = crate::DEFAULT_ANIM_SPEED_HZ * k;
                let on = (st.anim_speed_hz - speed).abs() < 1e-4;
                if ui.selectable_label(on, RichText::new(text).size(t.font_small)).backing_on_hover_text("Playback speed").clicked() {
                    st.anim_speed_hz = speed;
                }
            }
        }
        if kind == SweepKind::Frequency {
            let mut on = st.harmonic_vibrate;
            if ui
                .checkbox(&mut on, "Vibrate")
                .backing_on_hover_text("Play swings the response shape at the shown frequency instead of stepping through the sweep")
                .changed()
            {
                st.set_harmonic_vibrate(on);
            }
        }
    });
    let text = match kind {
        // A drop test's frame carries its exact time (an older result's frame k is its history
        // point k); the label shows milliseconds.
        SweepKind::DropTime => {
            let exact = sf.frames.get(idx).and_then(|f| f.value).filter(|t| t.is_finite());
            let seconds = exact
                .or_else(|| st.last_result.as_ref().and_then(|r| r.summary.drop_test.as_ref()).and_then(|d| d.history.get(idx)).map(|p| p.time_s));
            sweep_label(kind, idx, frames, seconds.map(|t| t * 1e3))
        }
        // A topology frame names its own iteration (`iter 24`, `final`).
        SweepKind::Iteration => iteration_label(idx, frames, sf.frames.get(idx).map(|f| f.label.as_str())),
        SweepKind::Time | SweepKind::Frequency => sweep_label(kind, idx, frames, frame_value(sf, idx)),
    };
    ui.label(RichText::new(text).size(t.font_small).color(t.text_dim));
    if frames < 2 {
        return;
    }
    let mut step = (idx + 1) as f64;
    let slider_opts = Slider { format: format_increment, ..Default::default() };
    ui.horizontal(|ui| {
        let label = match kind {
            SweepKind::Time => "Time:",
            SweepKind::Frequency => "Frequency:",
            SweepKind::Iteration => "Iteration:",
            SweepKind::DropTime => "Time:",
        };
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
        if solidcraft_ui_kit::slider(ui, &mut step, 1.0..=frames as f64, slider_opts).changed() && step.is_finite() {
            if !vibrate {
                st.set_anim_playing(false);
            }
            st.set_active_increment((step.round().max(1.0) as usize).saturating_sub(1));
        }
    });
}

/// The finite `(lo, hi)` range of `values`, widened to a span of one when flat or empty.
fn chart_range(values: impl Iterator<Item = f64>) -> (f64, f64) {
    let (lo, hi) = values.filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if !lo.is_finite() || !hi.is_finite() {
        return (0.0, 1.0);
    }
    if hi - lo > 0.0 { (lo, hi) } else { (lo - 0.5, hi + 0.5) }
}

/// The temperature–time chart's two lines inside `rect`: the largest and the smallest
/// temperature at each solved time (X = time, Y = temperature, rising upwards). Points with a
/// non-finite value are left out.
#[must_use]
pub fn temperature_chart_points(history: &[WireTimeTempPoint], rect: Rect) -> (Vec<egui::Pos2>, Vec<egui::Pos2>) {
    let (t0, t1) = chart_range(history.iter().map(|p| p.time_s));
    let (lo, hi) = chart_range(history.iter().flat_map(|p| [p.min_temperature_c, p.max_temperature_c]));
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let at = |time: f64, temp: f64| {
        let fx = ((time - t0) / (t1 - t0)) as f32;
        let fy = ((temp - lo) / (hi - lo)) as f32;
        pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
    };
    let line = |pick: fn(&WireTimeTempPoint) -> f64| {
        history.iter().filter(|p| p.time_s.is_finite() && pick(p).is_finite()).map(|p| at(p.time_s, pick(p))).collect::<Vec<_>>()
    };
    (line(|p| p.max_temperature_c), line(|p| p.min_temperature_c))
}

/// The horizontal position of `time_s` on the temperature chart inside `rect` (`None`: not
/// finite); clamped to the plot.
#[must_use]
pub fn time_cursor_left(history: &[WireTimeTempPoint], rect: Rect, time_s: f64) -> Option<f32> {
    if !time_s.is_finite() {
        return None;
    }
    let (t0, t1) = chart_range(history.iter().map(|p| p.time_s));
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let f = ((time_s - t0) / (t1 - t0)).clamp(0.0, 1.0) as f32;
    Some(plot.left() + f * plot.width())
}

/// The inline temperature–time chart (theme colours only): axes, the largest temperature (warning
/// colour) and the smallest (accent) over time, and a vertical cursor at the shown frame's time.
fn draw_temperature_chart(ui: &mut egui::Ui, history: &[WireTimeTempPoint], cursor_time_s: Option<f64>) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(LOAD_CURVE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    if let Some(left) = cursor_time_s.and_then(|time| time_cursor_left(history, rect, time)) {
        painter.line_segment([pos2(left, plot.top()), pos2(left, plot.bottom())], Stroke::new(1.0, t.text_dim));
    }
    let (max_line, min_line) = temperature_chart_points(history, rect);
    painter.add(egui::Shape::line(max_line, Stroke::new(1.5, t.warning)));
    painter.add(egui::Shape::line(min_line, Stroke::new(1.5, t.accent)));
    let small = egui::FontId::proportional(t.font_small);
    let (lo, hi) = chart_range(history.iter().flat_map(|p| [p.min_temperature_c, p.max_temperature_c]));
    let (_, end) = chart_range(history.iter().map(|p| p.time_s));
    painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, fmt_temperature(hi as f32), small.clone(), t.text_dim);
    painter.text(plot.left_bottom(), egui::Align2::LEFT_TOP, fmt_temperature(lo as f32), small.clone(), t.text_dim);
    painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("{} s", fmt_num(end)), small, t.text_dim);
    resp.backing_on_hover_text("Largest (warm colour) and smallest (accent) temperature against time; the line marks the frame shown");
}

/// The frequency response chart's points inside `rect`: one per swept frequency (X =
/// frequency, Y = largest amplitude from zero, rising upwards). Points with a non-finite value
/// are left out.
#[must_use]
pub fn frf_chart_points(sweep: &[WireHarmonicPoint], rect: Rect) -> Vec<egui::Pos2> {
    let (f0, f1) = chart_range(sweep.iter().map(|p| p.frequency_hz));
    let top = sweep.iter().map(|p| p.max_amplitude_m).filter(|a| a.is_finite()).fold(0.0, f64::max);
    let top = if top > 0.0 { top } else { 1.0 };
    let plot = rect.shrink(LOAD_CURVE_PAD);
    sweep
        .iter()
        .filter(|p| p.frequency_hz.is_finite() && p.max_amplitude_m.is_finite())
        .map(|p| {
            let fx = ((p.frequency_hz - f0) / (f1 - f0)) as f32;
            let fy = (p.max_amplitude_m.max(0.0) / top) as f32;
            pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
        })
        .collect()
}

/// The horizontal position of `frequency_hz` on the frequency response chart inside `rect`
/// (`None`: not finite); clamped to the plot.
#[must_use]
pub fn frequency_left(sweep: &[WireHarmonicPoint], rect: Rect, frequency_hz: f64) -> Option<f32> {
    if !frequency_hz.is_finite() {
        return None;
    }
    let (f0, f1) = chart_range(sweep.iter().map(|p| p.frequency_hz));
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let f = ((frequency_hz - f0) / (f1 - f0)).clamp(0.0, 1.0) as f32;
    Some(plot.left() + f * plot.width())
}

/// The sweep point nearest `frequency_hz` (`None`: no finite point, or the frequency is not
/// finite).
#[must_use]
pub fn nearest_sweep_point(sweep: &[WireHarmonicPoint], frequency_hz: f64) -> Option<usize> {
    if !frequency_hz.is_finite() {
        return None;
    }
    sweep
        .iter()
        .enumerate()
        .filter(|(_, p)| p.frequency_hz.is_finite() && p.max_amplitude_m.is_finite())
        .min_by(|a, b| (a.1.frequency_hz - frequency_hz).abs().total_cmp(&(b.1.frequency_hz - frequency_hz).abs()))
        .map(|(k, _)| k)
}

/// The chart position of sweep point `idx` (its place among the finite points [`frf_chart_points`] draws).
fn frf_point_at(sweep: &[WireHarmonicPoint], points: &[egui::Pos2], idx: usize) -> Option<egui::Pos2> {
    let finite = |p: &WireHarmonicPoint| p.frequency_hz.is_finite() && p.max_amplitude_m.is_finite();
    if !sweep.get(idx).is_some_and(finite) {
        return None;
    }
    let k = sweep.iter().take(idx).filter(|p| finite(p)).count();
    points.get(k).copied()
}

/// The inline frequency response chart (theme colours only): axes, the amplitude curve with a
/// dot per frequency, the resonance peak marked (warning colour) and the shown frequency's dot.
fn draw_frf_chart(ui: &mut egui::Ui, h: &WireHarmonicSummary, active_hz: Option<f64>) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(LOAD_CURVE_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(LOAD_CURVE_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let points = frf_chart_points(&h.sweep, rect);
    if let Some(left) = h.peak_index().and_then(|i| h.sweep.get(i)).and_then(|p| frequency_left(&h.sweep, rect, p.frequency_hz)) {
        painter.line_segment([pos2(left, plot.top()), pos2(left, plot.bottom())], Stroke::new(1.0, t.warning));
    }
    painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, t.accent)));
    for p in &points {
        painter.circle_filled(*p, 1.8, t.accent);
    }
    if let Some(peak) = h.peak_index().and_then(|i| frf_point_at(&h.sweep, &points, i)) {
        painter.circle_stroke(peak, 4.5, Stroke::new(1.5, t.warning));
    }
    if let Some(p) = active_hz.and_then(|hz| nearest_sweep_point(&h.sweep, hz)).and_then(|i| frf_point_at(&h.sweep, &points, i)) {
        painter.circle_filled(p, 3.5, t.accent);
        painter.circle_stroke(p, 3.5, Stroke::new(1.0, t.text));
    }
    let small = egui::FontId::proportional(t.font_small);
    let top_mm = h.sweep.iter().map(|p| p.max_amplitude_m).filter(|a| a.is_finite()).fold(0.0, f64::max) * 1e3;
    let (_, f1) = chart_range(h.sweep.iter().map(|p| p.frequency_hz));
    painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, format!("{} mm", fmt_num(top_mm)), small.clone(), t.text_dim);
    painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("{} Hz", fmt_num(f1)), small, t.text_dim);
    resp.backing_on_hover_text("Largest amplitude against frequency, one dot per swept frequency; the ring marks the resonance peak");
}

/// A small rounded label in theme colours.
fn draw_pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) -> egui::Response {
    let t = Tokens::get();
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, fg))
        .corner_radius(t.radius_sm)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(t.font_badge).strong().color(fg));
        })
        .response
}

/// What the Trust & Diagnostics section asked for this frame.
#[derive(Debug, Default)]
struct TrustActions {
    converge: bool,
    export_vtu: bool,
    export_all_frames: bool,
    export_report: bool,
    /// Reveal or Open the last saved export.
    #[cfg(not(target_arch = "wasm32"))]
    file_action: Option<crate::reveal::FileAction>,
}

/// How much to trust a stress-jump estimate: fine below 10%, doubtful below 25%, else poor.
#[must_use]
pub fn stress_jump_level(max_jump_rel: f64) -> u8 {
    if !max_jump_rel.is_finite() || max_jump_rel >= 0.25 {
        2
    } else if max_jump_rel >= 0.10 {
        1
    } else {
        0
    }
}

fn trust_colors(level: u8) -> (Color32, Color32) {
    let t = Tokens::get();
    match level {
        0 => (t.form_success, t.form_success_fill),
        1 => (t.warning, t.warning.gamma_multiply(0.18)),
        _ => (t.form_error, t.form_error_fill),
    }
}

/// Verdict badge text and level for a mesh study.
#[must_use]
pub fn verdict_badge(verdict: ConvergenceVerdict) -> (&'static str, u8) {
    match verdict {
        ConvergenceVerdict::Converged => ("Converged", 0),
        ConvergenceVerdict::Refining => ("Still refining", 1),
        ConvergenceVerdict::ProbablySingular => ("Probable singularity", 2),
    }
}

fn show_stress_jump(ui: &mut egui::Ui, jump: Option<&WireStressJumpStats>) {
    let t = Tokens::get();
    let Some(jump) = jump else {
        ui.label(RichText::new("Stress-jump error: not reported by this worker").size(t.font_small).color(t.text_dim));
        return;
    };
    let (fg, bg) = trust_colors(stress_jump_level(jump.max_jump_rel));
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Stress-jump error").size(t.font_small).color(t.text_dim));
        draw_pill(ui, &format!("{:.0}% max", jump.max_jump_rel * 100.0), fg, bg)
            .backing_on_hover_text("How much the element stresses disagree across shared nodes: large jumps mean the mesh is too coarse there");
        ui.label(RichText::new(format!("{:.1}% RMS", jump.rms_jump_rel * 100.0)).size(t.font_small).color(t.text_dim));
    });
    if !jump.max_jump_faces.is_empty() {
        let faces = jump.max_jump_faces.join(", ");
        ui.add(egui::Label::new(RichText::new(format!("Largest near {faces}")).size(t.font_small).color(t.text_dim)).wrap());
    }
}

fn show_mesh_quality(ui: &mut egui::Ui, quality: Option<&WireMeshQuality>, min_sj: f64) {
    let t = Tokens::get();
    let Some(q) = quality else {
        ui.label(RichText::new(format!("Mesh quality: min scaled Jacobian {min_sj:.3}")).size(t.font_small).color(t.text_dim));
        return;
    };
    ui.label(
        RichText::new(format!(
            "Mesh quality: SJ min {:.3} / mean {:.3} · dihedral {:.0}°–{:.0}° · {} slivers",
            q.min_scaled_jacobian, q.mean_scaled_jacobian, q.min_dihedral_deg, q.max_dihedral_deg, q.sliver_count
        ))
        .size(t.font_small)
        .color(t.text_dim),
    );
    // Five bars, worst (scaled Jacobian < 0.2) to best (>= 0.8).
    let peak = q.jacobian_bins.iter().copied().max().unwrap_or(0).max(1) as f32;
    let fills = [t.form_error, t.warning, t.warning, t.accent, t.form_success];
    let size = Vec2::new(ui.available_width().clamp(120.0, 200.0), 34.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let slot = rect.width() / 5.0;
    for (i, (count, fill)) in q.jacobian_bins.iter().zip(fills).enumerate() {
        let h = (rect.height() - 4.0) * (*count as f32 / peak);
        let x0 = rect.left() + slot * i as f32 + slot * 0.15;
        let bar = Rect::from_min_max(pos2(x0, rect.bottom() - 2.0 - h), pos2(x0 + slot * 0.7, rect.bottom() - 2.0));
        painter.rect_filled(bar, 1.0, fill);
    }
    painter.rect_stroke(rect, t.radius_sm, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let bins = q.jacobian_bins;
    response.backing_on_hover_text(format!(
        "Elements by scaled Jacobian: <0.2: {} · 0.2–0.4: {} · 0.4–0.6: {} · 0.6–0.8: {} · ≥0.8: {}",
        bins[0], bins[1], bins[2], bins[3], bins[4]
    ));
}

/// Keep the event peak and actual integration count in view on every row. The details
/// compare bodies over the full duration, independent of the viewport's sampled frame.
fn show_impact_convergence(ui: &mut egui::Ui, impact: &ImpactConvergence) {
    let t = Tokens::get();
    let heading = format!("Impact refinement · {} runs", impact.runs.len());
    ui.label(RichText::new(heading).strong().size(t.font_small).color(t.text));
    let verdict = |ok| if ok { "Converged" } else { "Unresolved" };
    let time = format!("Time refinement · {} · max change {:.2}%", verdict(impact.time_converged), 100.0 * impact.time_peak_change_rel);
    let mesh = format!("Mesh refinement · {} · max change {:.2}%", verdict(impact.mesh_converged), 100.0 * impact.mesh_peak_change_rel);
    for (text, resolved) in [(time, impact.time_converged), (mesh, impact.mesh_converged)] {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if resolved { t.text } else { t.warning })).wrap());
    }
    if !impact.runs.is_empty() && impact.runs.iter().all(|run| run.floor_contact_detected) {
        if let Some([low, high]) = impact.safety_factor_range {
            let range = format!("Observed diagnostic SF {low:.3}–{high:.3} across sampled runs only.");
            ui.add(egui::Label::new(RichText::new(range).size(t.font_small).color(t.text_dim)).wrap());
        }
        let notice = if impact.safety_factor_range.is_none() {
            Some("Safety factor unavailable")
        } else if impact.threshold_ambiguous {
            Some("Uncertainty reaches the yield threshold.")
        } else if !impact.time_converged || !impact.mesh_converged {
            Some("Yield threshold undetermined while refinement remains unresolved.")
        } else {
            None
        };
        if let Some(text) = notice {
            ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(t.warning)).wrap());
        }
    }
    for (i, run) in impact.runs.iter().enumerate() {
        let heading = format!(
            "{} {} mm · Δt ×{} · {} MPa",
            run.mesh_label,
            fmt_num(run.target_size_m * 1e3),
            fmt_num(run.dt_scale),
            fmt_num(run.peak_von_mises_pa * 1e-6)
        );
        egui::CollapsingHeader::new(RichText::new(heading).size(t.font_small).color(t.text)).id_salt(("fx_fea_impact_run", i, &run.solve_hash)).show(
            ui,
            |ui| {
                let details = format!(
                    "{} elements · {} ms · energy error {}%",
                    run.element_count,
                    fmt_num(run.duration_s * 1e3),
                    fmt_num(run.energy_balance_rel * 100.0)
                );
                ui.add(egui::Label::new(RichText::new(details).size(t.font_small).color(t.text_dim)).wrap());
                let force = format!("Peak window-averaged contact force {} N", fmt_num(run.peak_contact_force_n));
                ui.add(egui::Label::new(RichText::new(force).size(t.font_small).color(t.text_dim)).wrap());
                for body in &run.bodies {
                    let line = format!("{} · {} MPa · {} mm", body.id, fmt_num(body.max_von_mises_pa * 1e-6), fmt_num(body.max_displacement_m * 1e3));
                    ui.add(egui::Label::new(RichText::new(line).size(t.font_small).color(t.text)).wrap());
                }
                for warning in &run.warnings {
                    ui.add(egui::Label::new(RichText::new(warning).size(t.font_small).color(t.warning)).wrap());
                }
            },
        );
        let steps = format!("{} steps · min Δt {:.3e} s", run.increments, run.min_dt_s);
        ui.label(RichText::new(steps).size(t.font_small).color(t.text_dim));
        if !run.floor_contact_detected {
            ui.label(RichText::new("No floor contact").size(t.font_small).color(t.warning));
        }
    }
}

fn show_convergence(ui: &mut egui::Ui, report: &ConvergenceReport) {
    let t = Tokens::get();
    if let Some(impact) = &report.impact {
        show_impact_convergence(ui, impact);
        ui.add(egui::Label::new(RichText::new(&report.explanation).size(t.font_small).color(t.text_dim)).wrap());
        return;
    }
    let (label, level) = verdict_badge(report.verdict);
    let (fg, bg) = trust_colors(if report.safety_factor_withheld { level.max(1) } else { level });
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Mesh study").strong().size(t.font_small).color(t.text));
        draw_pill(ui, label, fg, bg);
    });
    if let Some(target) = &report.tracked_target {
        ui.label(RichText::new(format!("Tracking {target}")).size(t.font_small).color(t.text_dim));
    }
    egui::Grid::new("fx_fea_convergence_table").num_columns(5).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        for head in ["Level", "Size", "Elements", "|u| max", "σ tracked"] {
            ui.label(RichText::new(head).size(t.font_small).strong().color(t.text_dim));
        }
        ui.end_row();
        for l in &report.levels {
            ui.label(RichText::new(&l.label).size(t.font_small).color(t.text));
            ui.label(RichText::new(format!("{:.2} mm", l.target_size_m * 1e3)).size(t.font_small).color(t.text));
            ui.label(RichText::new(l.element_count.to_string()).size(t.font_small).color(t.text));
            ui.label(RichText::new(format!("{:.4} mm", l.max_displacement_m * 1e3)).size(t.font_small).color(t.text));
            ui.label(RichText::new(format!("{:.2} MPa", l.tracked_von_mises_pa * 1e-6)).size(t.font_small).color(t.text));
            ui.end_row();
        }
    });
    ui.label(
        RichText::new(format!("Medium → Fine: displacement {:.1}%, stress {:.1}%", report.disp_change_rel * 100.0, report.stress_change_rel * 100.0))
            .size(t.font_small)
            .color(t.text_dim),
    );
    ui.add(egui::Label::new(RichText::new(&report.explanation).size(t.font_small).color(fg)).wrap());
    for level in &report.levels {
        for warning in &level.warnings {
            warning_text(ui, &format!("{} · {warning}", level.label));
        }
    }
}

/// What the Parametric Design Sweep section asked for this frame.
#[derive(Debug, Default)]
struct SweepActions {
    run: bool,
    cancel: bool,
}

/// Shown when the design has no user parameter to sweep.
pub const SWEEP_NO_PARAMS_HINT: &str = "Add a user parameter (Parameters) to sweep design dimensions.";
/// Size of the inline sweep chart (points).
pub const SWEEP_CHART_SIZE: Vec2 = Vec2::new(240.0, 105.0);
/// Inner margin of the sweep chart's plot area (points).
const SWEEP_CHART_PAD: f32 = 14.0;

/// The headline result a sweep's table and chart show: the first one its points carry, in the
/// order stress, first frequency, highest temperature, end-time temperature (a transient from a
/// worker that did not report the all-time one), buckling load factor, displacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepMetric {
    Stress,
    Frequency,
    Temperature,
    FinalTemperature,
    LoadFactor,
    Displacement,
}

impl SweepMetric {
    const ORDER: [Self; 6] = [Self::Stress, Self::Frequency, Self::Temperature, Self::FinalTemperature, Self::LoadFactor, Self::Displacement];

    /// The metric `report`'s points carry, if any point carries one.
    #[must_use]
    pub fn for_report(report: &SweepReport) -> Option<Self> {
        Self::ORDER.into_iter().find(|m| report.points.iter().any(|p| m.value(p).is_some()))
    }

    /// The column heading, with its display unit.
    #[must_use]
    pub fn header(self) -> &'static str {
        match self {
            Self::Stress => "Stress (MPa)",
            Self::Frequency => "Freq (Hz)",
            Self::Temperature => "Max temp (°C)",
            Self::FinalTemperature => "End temp (°C)",
            Self::LoadFactor => "Load factor",
            Self::Displacement => "Disp (mm)",
        }
    }

    /// `point`'s value in the display unit, when finite.
    #[must_use]
    pub fn value(self, point: &SweepPoint) -> Option<f64> {
        let v = match self {
            Self::Stress => point.max_von_mises_pa.map(|v| v / 1e6),
            Self::Frequency => point.first_freq_hz,
            Self::Temperature => point.max_temperature_c,
            Self::FinalTemperature => point.final_temperature_c,
            Self::LoadFactor => point.critical_blf,
            Self::Displacement => point.max_displacement_m.map(|v| v * 1e3),
        }?;
        v.is_finite().then_some(v)
    }
}

/// The sweep chart's points inside `rect`, one per point with a finite value and `metric`
/// (X = swept value, Y = metric, rising upwards), in rising swept value.
#[must_use]
pub fn sweep_chart_points(report: &SweepReport, metric: SweepMetric, rect: Rect) -> Vec<egui::Pos2> {
    let mut pairs: Vec<(f64, f64)> =
        report.points.iter().filter(|p| p.value.is_finite()).filter_map(|p| metric.value(p).map(|m| (p.value, m))).collect();
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some((first, last)) = pairs.first().zip(pairs.last()) else {
        return Vec::new();
    };
    let (x_lo, x_hi) = (first.0, last.0);
    let y_lo = pairs.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let y_hi = pairs.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let span = |lo: f64, hi: f64| if hi - lo > 0.0 && (hi - lo).is_finite() { hi - lo } else { 1.0 };
    let (x_span, y_span) = (span(x_lo, x_hi), span(y_lo, y_hi));
    let plot = rect.shrink(SWEEP_CHART_PAD);
    // A single point, or a flat metric, sits in the middle.
    let frac = |v: f64, lo: f64, s: f64, flat: bool| if flat { 0.5 } else { ((v - lo) / s).clamp(0.0, 1.0) as f32 };
    let x_flat = x_hi <= x_lo;
    let y_flat = y_hi <= y_lo;
    pairs
        .iter()
        .map(|(x, y)| {
            pos2(plot.left() + frac(*x, x_lo, x_span, x_flat) * plot.width(), plot.bottom() - frac(*y, y_lo, y_span, y_flat) * plot.height())
        })
        .collect()
}

/// The inline sweep chart (theme colours only): axes, the metric against the swept value with a
/// dot per point, and the value range on the axes.
fn draw_sweep_chart(ui: &mut egui::Ui, report: &SweepReport, metric: SweepMetric) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(SWEEP_CHART_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(SWEEP_CHART_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let points = sweep_chart_points(report, metric, rect);
    if points.len() > 1 {
        painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, t.accent)));
    }
    for p in &points {
        painter.circle_filled(*p, 2.2, t.accent);
    }
    let small = egui::FontId::proportional(t.font_small);
    let finite: Vec<f64> = report.points.iter().filter_map(|p| metric.value(p)).collect();
    let y_hi = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let y_lo = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let xs: Vec<f64> = report.points.iter().map(|p| p.value).filter(|v| v.is_finite()).collect();
    let x_lo = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let x_hi = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, metric.header(), small.clone(), t.text_dim);
    if y_hi.is_finite() && y_lo.is_finite() {
        painter.text(plot.right_top(), egui::Align2::RIGHT_BOTTOM, format!("{} – {}", fmt_num(y_lo), fmt_num(y_hi)), small.clone(), t.text_dim);
    }
    if x_hi.is_finite() && x_lo.is_finite() {
        let unit = report.unit.trim();
        painter.text(plot.left_bottom(), egui::Align2::LEFT_TOP, format!("{} {unit}", fmt_num(x_lo)), small.clone(), t.text_dim);
        painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("{} {unit}", fmt_num(x_hi)), small, t.text_dim);
    }
    resp.backing_on_hover_text(format!("{} against `{}`, one dot per solved design point", metric.header(), report.parameter));
}

/// The `parameters.change` command that applies `point`'s value to the swept parameter.
#[must_use]
pub fn sweep_apply_action(report: &SweepReport, point: &SweepPoint) -> (String, Value) {
    ("parameters.change".to_owned(), json!({"name": report.parameter, "expression": point.expression}))
}

/// Notice shown on shell studies where CAD solid mass and modeled shell mass differ (C3).
pub const SHELL_MASS_MISMATCH_NOTICE: &str = "Shell study: CAD mass uses the solid body volume while Modeled shell mass uses the fixed shell thickness. Varying solid thickness changes CAD mass without changing the fixed shell thickness.";

/// Banner text shown when a sweep or optimization report predates a study or non-varied model edit (C2).
pub const REPORT_STALE_NOTICE: &str = "Historical / Stale (study or model changed since run)";

/// Deduplicated warnings across a report header and its evaluated points (B6).
fn collect_unique_warnings<'a>(top: &'a [String], point_lists: impl Iterator<Item = &'a [String]>) -> Vec<String> {
    let mut out = Vec::new();
    for w in top.iter().chain(point_lists.flatten()) {
        let trimmed = w.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Show a deduplicated warning list for sweep/optimization reports (expanded when <= 3 warnings).
fn show_report_warnings(ui: &mut egui::Ui, id: &str, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    let t = Tokens::get();
    let heading = format!("Warnings ({})", warnings.len());
    egui::CollapsingHeader::new(RichText::new(heading).size(t.font_small).color(t.warning)).id_salt(id).default_open(warnings.len() <= 3).show(
        ui,
        |ui| {
            for warn in warnings {
                ui.add(egui::Label::new(RichText::new(format!("• {warn}")).size(t.font_small).color(t.warning)).wrap());
            }
        },
    );
}

/// The sweep's results: staleness and provisional/shell notices, one row per point (value, CAD
/// mass, optional Modeled shell mass, headline metric, safety factor and an Apply button), then
/// the chart.
fn show_sweep_report(ui: &mut egui::Ui, report: &SweepReport, stale: bool, is_shell: bool, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let has_modeled_mass = report.points.iter().any(|p| p.modeled_mass_kg.is_some_and(f64::is_finite));
    let provisional = report.provisional_feasibility
        || report
            .points
            .iter()
            .any(|p| p.provisional_feasibility || p.safety_assessment.as_ref().is_some_and(|a| a.status != SafetyStatus::Converged));
    if stale || provisional {
        ui.horizontal_wrapped(|ui| {
            if stale {
                draw_pill(ui, "Historical / Stale", t.warning, t.warning.gamma_multiply(0.18))
                    .backing_on_hover_text("Study inputs or non-varied model geometry changed after this sweep started");
            }
            if provisional {
                draw_pill(ui, "Provisional", t.warning, t.warning.gamma_multiply(0.18)).backing_on_hover_text(
                    "Results rest on provisional assumptions (such as assumed steel, inferred faces, unsettled airflow, or decoupled shell thickness)",
                );
            }
        });
    }
    if stale {
        ui.add(egui::Label::new(RichText::new(REPORT_STALE_NOTICE).size(t.font_small).color(t.warning)).wrap());
    }
    if is_shell || has_modeled_mass {
        ui.add(egui::Label::new(RichText::new(SHELL_MASS_MISMATCH_NOTICE).size(t.font_small).color(t.warning)).wrap());
    }
    let warnings = collect_unique_warnings(&report.warnings, report.points.iter().map(|p| p.warnings.as_slice()));
    show_report_warnings(ui, "fx_fea_sweep_warnings", &warnings);

    let metric = SweepMetric::for_report(report);
    let dash = || RichText::new("—").size(t.font_small).color(t.text_dim);
    let cell = |text: String| RichText::new(text).size(t.font_small);
    let num_cols = if has_modeled_mass { 6 } else { 5 };
    egui::Grid::new("fx_fea_sweep_table").num_columns(num_cols).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        let head = |text: &str| RichText::new(text).size(t.font_small).strong().color(t.text_dim);
        ui.label(head("Value"));
        if has_modeled_mass {
            ui.label(head("CAD Mass (g)")).backing_on_hover_text("Solid CAD body mass (CAD volume × density)");
            ui.label(head("Modeled Shell Mass (g)")).backing_on_hover_text("Thin-wall shell solver mass (shell area × shell thickness × density)");
        } else {
            ui.label(head("Mass (g)"));
        }
        ui.label(head(metric.map_or("Result", SweepMetric::header)));
        ui.label(head("SF"));
        ui.label("");
        ui.end_row();
        for point in &report.points {
            ui.label(cell(point.expression.clone()));
            if let Some(why) = point.error.as_deref() {
                ui.label(dash());
                if has_modeled_mass {
                    ui.label(dash());
                }
                ui.label(RichText::new("failed").size(t.font_small).color(t.form_error)).backing_on_hover_text(why);
                ui.label(dash());
                ui.label("");
                ui.end_row();
                continue;
            }
            match point.mass_kg.filter(|m| m.is_finite()) {
                Some(kg) => ui.label(cell(fmt_num(kg * 1e3))),
                None => ui.label(dash()),
            };
            if has_modeled_mass {
                match point.modeled_mass_kg.filter(|m| m.is_finite()) {
                    Some(kg) => ui.label(cell(fmt_num(kg * 1e3))),
                    None => ui.label(dash()),
                };
            }
            match metric.and_then(|m| m.value(point)) {
                Some(v) => ui.label(cell(fmt_num(v))),
                None => ui.label(dash()),
            };
            if let Some(a) = point.safety_assessment.as_ref().filter(|a| a.status != SafetyStatus::Converged) {
                let text = match (a.status, a.diagnostic_safety_factor.filter(|sf| sf.is_finite() && *sf > 0.0)) {
                    (SafetyStatus::Diagnostic, Some(sf)) => format!("Diagnostic SF {sf:.3}"),
                    _ => safety_label(a.status).to_owned(),
                };
                ui.label(cell(text).color(t.warning)).backing_on_hover_text(&a.reason);
            } else {
                match point.min_safety_factor.filter(|v| v.is_finite() && *v > 0.0) {
                    Some(sf) if point.provisional_feasibility || !point.warnings.is_empty() => {
                        let tip = if point.warnings.is_empty() {
                            "Provisional: relies on unverified assumptions".to_owned()
                        } else {
                            point.warnings.join("\n")
                        };
                        ui.label(RichText::new(format!("{sf:.2} *")).size(t.font_small).color(t.warning)).backing_on_hover_text(tip);
                    }
                    Some(sf) => {
                        ui.label(cell(format!("{sf:.2}")));
                    }
                    None => {
                        ui.label(dash());
                    }
                }
            }
            let tip = if stale {
                "Study or model changed since this sweep ran — run Sweep again before applying".to_owned()
            } else if provisional {
                format!("Set {} to {} for exploration. The result is provisional.", report.parameter, point.expression)
            } else {
                format!("Set `{}` to {}", report.parameter, point.expression)
            };
            if ui.add_enabled(!stale, egui::Button::new("Apply").small()).backing_on_hover_text(tip).clicked() {
                actions.push(sweep_apply_action(report, point));
            }
            ui.end_row();
        }
    });
    if let Some(metric) = metric {
        ui.add_space(t.space_2);
        draw_sweep_chart(ui, report, metric);
    }
}

/// The Parametric Design Sweep card: a collapsed section under Trust & Diagnostics.
fn show_sweep_section(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
    out: &mut SweepActions,
) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    egui::CollapsingHeader::new(RichText::new("Parametric Design Sweep").strong().size(t.font_small).color(t.text_dim))
        .id_salt("fx_fea_sweep_section")
        .default_open(false)
        .show(ui, |ui| sweep_body(st, session, study, ui, actions, out));
}

/// Inclusive range of a sweep's step count.
const SWEEP_STEPS_RANGE: std::ops::RangeInclusive<u32> = 2..=25;
const _: () = assert!(*SWEEP_STEPS_RANGE.start() as usize == fx_fea_types::MIN_SWEEP_POINTS);
const _: () = assert!(*SWEEP_STEPS_RANGE.end() as usize == fx_fea_types::MAX_SWEEP_POINTS);

/// The sweep card's body: the parameter and range, Run Sweep (or Cancel with progress while it
/// runs), why the last sweep failed, and the selected study's last report.
fn sweep_body(st: &mut State, session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>, out: &mut SweepActions) {
    let t = Tokens::get();
    let params = fx_engine_fea::sweep::list_user_parameters(&session.doc);
    if params.is_empty() {
        ui.add(egui::Label::new(RichText::new(SWEEP_NO_PARAMS_HINT).size(t.font_small).color(t.text_dim)).wrap());
    } else {
        let mut idx = params.iter().position(|(name, _, _)| *name == st.sweep_param).unwrap_or(0);
        let options: Vec<String> = params.iter().map(|(name, expr, _)| format!("{name} = {expr}")).collect();
        let option_refs: Vec<&str> = options.iter().map(String::as_str).collect();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Parameter").size(t.font_small));
            solidcraft_ui_kit::dropdown(ui, "fx_fea_sweep_param", &mut idx, &option_refs);
        });
        let unit = params.get(idx).map(|(_, _, unit)| unit.trim().to_owned()).unwrap_or_default();
        if let Some((name, _, _)) = params.get(idx) {
            st.sweep_param.clone_from(name);
        }
        let suffix = if unit.is_empty() || unit.eq_ignore_ascii_case("none") { String::new() } else { format!(" {unit}") };
        ui.horizontal_wrapped(|ui| {
            for (label, value) in [("Min", &mut st.sweep_min), ("Max", &mut st.sweep_max)] {
                ui.label(RichText::new(label).size(t.font_small));
                let mut shown = *value;
                let field = unit_number(&mut shown, 0.1).suffix(suffix.as_str());
                if unit_drag_value(ui, field, FeaUnit::from_display(&suffix), Some(session.doc.as_ref())).changed() && shown.is_finite() {
                    *value = shown;
                }
            }
            ui.label(RichText::new("Steps (2–25)").size(t.font_small));
            ui.add(egui::DragValue::new(&mut st.sweep_steps).range(SWEEP_STEPS_RANGE));
        });
        st.sweep_steps = st.sweep_steps.clamp(*SWEEP_STEPS_RANGE.start(), *SWEEP_STEPS_RANGE.end());

        ui.add_space(t.space_2);
        if st.is_sweeping() {
            let (done, total) = st.sweep_progress.unwrap_or((0, st.sweep_steps as usize));
            ui.horizontal(|ui| {
                if ui.button("Cancel").backing_on_hover_text("Stop the design sweep").clicked() {
                    out.cancel = true;
                }
                ui.label(RichText::new(format!("{done} / {total}")).size(t.font_small).color(t.text_dim));
            });
        } else {
            let ready = crate::session_readiness(session, study).is_ok() && st.sweep_min < st.sweep_max;
            let tip = "Rebuild and solve the study at each value; the design keeps its own value";
            if ui.add_enabled(ready, egui::Button::new("Run Sweep")).backing_on_hover_text(tip).clicked() {
                out.run = true;
            }
        }
    }
    if let Some(why) = st.sweep_error.as_ref() {
        ui.add(egui::Label::new(RichText::new(why).size(t.font_small).color(t.form_error)).wrap());
    }
    let stale = st.is_sweep_report_stale(session);
    let is_shell = study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some());
    if let Some(report) = st.sweep_report.as_ref().filter(|r| r.study_id == study.id) {
        ui.add_space(t.space_2);
        show_sweep_report(ui, report, stale, is_shell, actions);
    }
}

/// What the Design Optimizer section asked for this frame.
#[derive(Debug, Default)]
struct OptimizeActions {
    run: bool,
    cancel: bool,
}

/// Shown when the design has no user parameter for the optimizer to vary.
pub const OPTIMIZE_NO_PARAMS_HINT: &str = "Add a user parameter (Parameters) for the optimizer to vary.";

/// The objective's menu label.
#[must_use]
pub const fn objective_label(objective: OptimizeObjective) -> &'static str {
    match objective {
        OptimizeObjective::MinimizeMass => "Min Mass",
        OptimizeObjective::MinimizeDisplacement => "Min Displacement",
        OptimizeObjective::MinimizeStress => "Min Stress",
        OptimizeObjective::MaximizeFirstFrequency => "Max 1st Frequency",
    }
}

/// The objective's short name and display unit, for progress and table headings.
#[must_use]
pub const fn objective_metric(objective: OptimizeObjective) -> (&'static str, &'static str) {
    match objective {
        OptimizeObjective::MinimizeMass => ("mass", "g"),
        OptimizeObjective::MinimizeDisplacement => ("displacement", "mm"),
        OptimizeObjective::MinimizeStress => ("stress", "MPa"),
        OptimizeObjective::MaximizeFirstFrequency => ("frequency", "Hz"),
    }
}

/// An objective value (kg, m, Pa or Hz) in its display unit (g, mm, MPa or Hz).
#[must_use]
pub fn objective_display(objective: OptimizeObjective, value: f64) -> f64 {
    match objective {
        OptimizeObjective::MinimizeMass | OptimizeObjective::MinimizeDisplacement => value * 1e3,
        OptimizeObjective::MinimizeStress => value * 1e-6,
        OptimizeObjective::MaximizeFirstFrequency => value,
    }
}

/// `12.3 g`, or a dash when `value` is not finite.
fn objective_text(objective: OptimizeObjective, value: Option<f64>) -> String {
    let (_, unit) = objective_metric(objective);
    value.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), |v| format!("{} {unit}", fmt_num(objective_display(objective, v))))
}

/// The running optimizer's line: `Eval 3/20 — best mass 12.3 g`.
#[must_use]
pub fn optimize_progress_label(objective: OptimizeObjective, progress: &crate::OptimizeProgress) -> String {
    let (name, _) = objective_metric(objective);
    format!("Eval {}/{} — best {name} {}", progress.done, progress.total, objective_text(objective, progress.best_objective))
}

/// The optimization's summary lines and whether each is a warning: how the search ended, the
/// best design's objective against the start, and whether it meets every limit.
#[must_use]
pub fn optimize_summary_lines(report: &OptimizeReport) -> Vec<(String, bool)> {
    let n = report.evaluations.len();
    let mut lines = vec![if report.converged {
        (format!("Converged after {n} designs"), false)
    } else {
        (format!("Used the budget ({n} designs): the optimum may lie further on"), true)
    }];
    let (name, _) = objective_metric(report.objective);
    let change = match (report.initial_objective, report.best_objective) {
        (Some(a), Some(b)) if a.is_finite() && b.is_finite() && a.abs() > 0.0 => format!(" ({:+.1}%)", (b / a - 1.0) * 100.0),
        _ => String::new(),
    };
    lines.push((
        format!(
            "Best {name}: {} (start {}){change}",
            objective_text(report.objective, report.best_objective),
            objective_text(report.objective, report.initial_objective)
        ),
        false,
    ));
    match report.best() {
        Some(best) if best.error.is_some() => lines.push(("No design was solved".to_owned(), true)),
        Some(best) if !best.objective_value.is_some_and(f64::is_finite) => {
            lines.push(("Best design has no valid objective value".to_owned(), true));
        }
        Some(best) if best.feasible && fx_engine_fea::optimize::qualified_winner(report).is_none() => {
            lines.push(("Provisional feasibility: winner relies on unverified assumptions (check warnings)".to_owned(), true));
        }
        Some(best) if best.feasible => {}
        Some(_) => lines.push(("No design met every limit: the best is the closest one".to_owned(), true)),
        None => lines.push(("No design was solved".to_owned(), true)),
    }
    lines
}

/// The `parameters.change` commands that apply `point`'s values to the driven parameters.
#[must_use]
pub fn optimize_apply_actions(report: &OptimizeReport, point: &OptimizePoint) -> Vec<(String, Value)> {
    report
        .variables
        .iter()
        .zip(&point.expressions)
        .map(|(var, expression)| ("parameters.change".to_owned(), json!({"name": var.name, "expression": expression})))
        .collect()
}

/// The optimization history chart's points inside `rect`: every solved design's objective (X =
/// evaluation, Y = objective in its own direction, better upwards) and the best so far.
#[must_use]
pub fn optimize_chart_points(report: &OptimizeReport, rect: Rect) -> (Vec<egui::Pos2>, Vec<egui::Pos2>) {
    let values: Vec<Option<f64>> = report.evaluations.iter().map(|p| p.objective_value.filter(|v| v.is_finite() && p.error.is_none())).collect();
    let (lo, hi) = chart_range(values.iter().flatten().copied());
    let plot = rect.shrink(SWEEP_CHART_PAD);
    let last = values.len().saturating_sub(1).max(1) as f32;
    let maximize = report.objective.maximizes();
    let at = |i: usize, v: f64| {
        let fx = if values.len() < 2 { 0.5 } else { i as f32 / last };
        let up = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
        let fy = if maximize { up } else { 1.0 - up };
        pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
    };
    let designs = values.iter().enumerate().filter_map(|(i, v)| v.map(|v| at(i, v))).collect();
    let best = (0..report.evaluations.len())
        .filter_map(|i| {
            let k = fx_engine_fea::optimize::best_index(report.evaluations.get(..=i)?, maximize)?;
            values.get(k).copied().flatten().map(|v| at(i, v))
        })
        .collect();
    (designs, best)
}

/// The optimization history chart (theme colours only): a dot per design, the best so far as a
/// line, better upwards.
fn draw_optimize_chart(ui: &mut egui::Ui, report: &OptimizeReport) {
    let t = Tokens::get();
    let (rect, resp) = ui.allocate_exact_size(SWEEP_CHART_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius_sm, t.panel_header);
    let plot = rect.shrink(SWEEP_CHART_PAD);
    let axis = Stroke::new(1.0, t.border);
    painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let (designs, best) = optimize_chart_points(report, rect);
    if best.len() > 1 {
        painter.add(egui::Shape::line(best, Stroke::new(1.5, t.accent)));
    }
    for p in &designs {
        painter.circle_filled(*p, 2.0, t.text_dim);
    }
    let small = egui::FontId::proportional(t.font_small);
    let (name, unit) = objective_metric(report.objective);
    painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, format!("{name} ({unit})"), small.clone(), t.text_dim);
    painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("{} designs", report.evaluations.len()), small, t.text_dim);
    resp.backing_on_hover_text("Each design's objective (dots) and the best so far (line), better upwards");
}

/// Action eligibility for the optimization report's best candidate (C1, B4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptimizeApplyState {
    /// Current, verified, feasible winner with a valid finite objective — Apply Optimal enabled.
    Qualified,
    /// Study or non-varied model changed since the run — Apply Optimal disabled.
    Stale,
    /// Constraints held only under provisional assumptions — Apply Optimal disabled.
    Provisional,
    /// Valid solved candidate, but one or more limits were missed — Apply Optimal disabled,
    /// separate explicit action offered to try the infeasible design.
    Infeasible,
    /// Candidate failed or lacks a valid finite objective — Apply Optimal disabled.
    Invalid,
}

fn optimize_apply_state(report: &OptimizeReport, best: &OptimizePoint, stale: bool) -> OptimizeApplyState {
    if stale {
        return OptimizeApplyState::Stale;
    }
    if best.error.is_some() || !best.objective_value.is_some_and(f64::is_finite) {
        return OptimizeApplyState::Invalid;
    }
    if fx_engine_fea::optimize::uses_strength(report.objective, &report.constraints)
        && best.safety_assessment.as_ref().is_none_or(|a| a.status != SafetyStatus::Converged)
    {
        return OptimizeApplyState::Provisional;
    }
    if !best.feasible {
        return OptimizeApplyState::Infeasible;
    }
    if fx_engine_fea::optimize::qualified_winner(report).is_none() {
        return OptimizeApplyState::Provisional;
    }
    OptimizeApplyState::Qualified
}

/// The optimization's results: staleness and provisional/shell notices, the summary, the best
/// design with Apply Optimal (only enabled for a current, verified, feasible winner with a valid
/// objective), the chart and the history table.
fn show_optimize_report(ui: &mut egui::Ui, report: &OptimizeReport, stale: bool, is_shell: bool, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let has_modeled_mass = report.evaluations.iter().any(|p| p.modeled_mass_kg.is_some_and(f64::is_finite));
    let provisional = report.provisional_feasibility
        || report.best().is_some_and(|b| b.provisional_feasibility || optimize_apply_state(report, b, false) == OptimizeApplyState::Provisional);
    if stale || provisional {
        ui.horizontal_wrapped(|ui| {
            if stale {
                draw_pill(ui, "Historical / Stale", t.warning, t.warning.gamma_multiply(0.18))
                    .backing_on_hover_text("Study inputs or non-varied model geometry changed after this optimization started");
            }
            if provisional {
                draw_pill(ui, "Provisional Feasibility", t.warning, t.warning.gamma_multiply(0.18)).backing_on_hover_text(PROVISIONAL_TIP);
            }
        });
    }
    if stale {
        ui.add(egui::Label::new(RichText::new(REPORT_STALE_NOTICE).size(t.font_small).color(t.warning)).wrap());
    }
    if is_shell || has_modeled_mass {
        ui.add(egui::Label::new(RichText::new(SHELL_MASS_MISMATCH_NOTICE).size(t.font_small).color(t.warning)).wrap());
    }
    let warnings = collect_unique_warnings(&report.warnings, report.evaluations.iter().map(|p| p.warnings.as_slice()));
    show_report_warnings(ui, "fx_fea_optimize_warnings", &warnings);

    for (text, warn) in optimize_summary_lines(report) {
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(if warn { t.warning } else { t.text })).wrap());
    }
    if let Some(best) = report.best().filter(|b| b.error.is_none()) {
        let design: Vec<String> = report.variables.iter().zip(&best.expressions).map(|(v, e)| format!("{} = {e}", v.name)).collect();
        ui.add(egui::Label::new(RichText::new(design.join(", ")).size(t.font_small).color(t.text)).wrap());
        if let Some(shell_kg) = best.modeled_mass_kg.filter(|v| v.is_finite()) {
            let cad_text = best.mass_kg.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), |kg| format!("{} g", fmt_num(kg * 1e3)));
            let shell_text = format!("{} g", fmt_num(shell_kg * 1e3));
            ui.add(
                egui::Label::new(
                    RichText::new(format!("CAD mass: {cad_text} · Modeled shell mass: {shell_text}")).size(t.font_small).color(t.text_dim),
                )
                .wrap(),
            );
        }
        let state = optimize_apply_state(report, best, stale);
        if state == OptimizeApplyState::Provisional
            && let Some(assessment) = best.safety_assessment.as_ref().filter(|a| a.status != SafetyStatus::Converged)
        {
            show_safety_assessment(ui, assessment, false);
        }
        let can_apply_optimal = state == OptimizeApplyState::Qualified;
        let tip = match state {
            OptimizeApplyState::Qualified => "Set the parameters to the best design (one undoable change each)",
            OptimizeApplyState::Stale => "Study or model changed since this optimization ran — run Optimize again before applying",
            OptimizeApplyState::Provisional => PROVISIONAL_TIP,
            OptimizeApplyState::Infeasible => "No design met every limit — Apply Optimal requires a feasible winner with a valid objective",
            OptimizeApplyState::Invalid => "Best design has no valid objective value — run Optimize again before applying",
        };
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(can_apply_optimal, egui::Button::new("Apply Optimal")).backing_on_hover_text(tip).clicked() {
                actions.extend(optimize_apply_actions(report, best));
            }
            if state == OptimizeApplyState::Infeasible {
                let try_tip = "Apply this closest design even though it missed one or more limits (one undoable change each)";
                if ui.button("Try Infeasible Design").backing_on_hover_text(try_tip).clicked() {
                    actions.extend(optimize_apply_actions(report, best));
                }
            }
        });
    }
    ui.add_space(t.space_2);
    draw_optimize_chart(ui, report);
    egui::CollapsingHeader::new(RichText::new("History").size(t.font_small).color(t.text_dim))
        .id_salt("fx_fea_optimize_history")
        .default_open(false)
        .show(ui, |ui| {
            let (name, unit) = objective_metric(report.objective);
            let obj_head = if has_modeled_mass && report.objective == OptimizeObjective::MinimizeMass {
                "CAD mass (g)".to_owned()
            } else {
                format!("{name} ({unit})")
            };
            let head = |text: &str| RichText::new(text).size(t.font_small).strong().color(t.text_dim);
            let cell = |text: String| RichText::new(text).size(t.font_small);
            let num_cols = if has_modeled_mass { 5 } else { 4 };
            egui::Grid::new("fx_fea_optimize_table").num_columns(num_cols).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
                ui.label(head("#"));
                ui.label(head("Design"));
                ui.label(head(&obj_head));
                if has_modeled_mass {
                    ui.label(head("Modeled shell mass (g)"));
                }
                ui.label(head("Limits"));
                ui.end_row();
                for (i, point) in report.evaluations.iter().enumerate() {
                    let marker = if report.best_index == Some(i) && point.error.is_none() { "★" } else { "" };
                    ui.label(cell(format!("{}{marker}", i + 1)));
                    ui.label(cell(point.expressions.join(", ")));
                    if let Some(why) = point.error.as_deref() {
                        ui.label(RichText::new("failed").size(t.font_small).color(t.form_error)).backing_on_hover_text(why);
                        if has_modeled_mass {
                            ui.label("");
                        }
                        ui.label("");
                    } else {
                        let v = point.objective_value.filter(|v| v.is_finite()).map(|v| fmt_num(objective_display(report.objective, v)));
                        ui.label(cell(v.unwrap_or_else(|| "—".to_owned())));
                        if has_modeled_mass {
                            let sm = point.modeled_mass_kg.filter(|v| v.is_finite()).map(|kg| fmt_num(kg * 1e3));
                            ui.label(cell(sm.unwrap_or_else(|| "—".to_owned())));
                        }
                        let (text, colour) = if !point.feasible {
                            ("broken", t.warning)
                        } else if point.provisional_feasibility || (provisional && report.best().is_some_and(|b| b.iteration == point.iteration)) {
                            ("provisional", t.warning)
                        } else {
                            ("met", t.text_dim)
                        };
                        let resp = ui.label(RichText::new(text).size(t.font_small).color(colour));
                        if point.provisional_feasibility && !point.warnings.is_empty() {
                            resp.backing_on_hover_text(point.warnings.join("\n"));
                        }
                    }
                    ui.end_row();
                }
            });
        });
}

/// The Design Optimizer card: a collapsed section under the Parametric Design Sweep.
fn show_optimizer_section(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
    out: &mut OptimizeActions,
) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    egui::CollapsingHeader::new(RichText::new("Design Optimizer").strong().size(t.font_small).color(t.text_dim))
        .id_salt("fx_fea_optimizer_section")
        .default_open(false)
        .show(ui, |ui| optimizer_body(st, session, study, ui, actions, out));
}

/// An optional limit's row: a checkbox (ticking it sets `default`) and its value.
fn limit_row(ui: &mut egui::Ui, label: &str, tip: &str, value: &mut Option<f64>, default: f64, suffix: &str) {
    let t = Tokens::get();
    let mut on = value.is_some();
    if ui.checkbox(&mut on, RichText::new(label).size(t.font_small)).backing_on_hover_text(tip).changed() {
        *value = on.then_some(default);
    }
    if let Some(v) = value.as_mut() {
        let mut shown = *v;
        let field = unit_number(&mut shown, 0.05).range(1e-6..=1e9).suffix(suffix);
        if unit_drag_value(ui, field, FeaUnit::from_display(suffix), None).changed() && shown.is_finite() {
            *v = shown;
        }
    }
}

/// The optimizer card's body: the driven parameters with their bounds, the objective, the
/// optional limits and the budget, Optimize (or Cancel with progress while it runs), why the
/// last run failed, and the selected study's last report.
fn optimizer_body(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
    out: &mut OptimizeActions,
) {
    let t = Tokens::get();
    let params = fx_engine_fea::sweep::user_parameter_values(&session.doc);
    if params.is_empty() {
        ui.add(egui::Label::new(RichText::new(OPTIMIZE_NO_PARAMS_HINT).size(t.font_small).color(t.text_dim)).wrap());
    } else {
        let running = st.is_optimizing();
        let named: Vec<(String, Option<f64>)> = params.iter().map(|(p, v)| (p.name.clone(), *v)).collect();
        let options: Vec<String> = params.iter().map(|(p, _)| format!("{} = {}", p.name, p.expression)).collect();
        let option_refs: Vec<&str> = options.iter().map(String::as_str).collect();
        // Drop parameters the design no longer has.
        st.optimizer.variables.retain(|v| named.iter().any(|(n, _)| *n == v.name));
        let mut remove = None;
        ui.add_enabled_ui(!running, |ui| {
            for (i, var) in st.optimizer.variables.iter_mut().enumerate() {
                let mut idx = named.iter().position(|(n, _)| *n == var.name).unwrap_or(0);
                ui.horizontal(|ui| {
                    if solidcraft_ui_kit::dropdown(ui, &format!("fx_fea_opt_param_{i}"), &mut idx, &option_refs).changed()
                        && let Some((name, value)) = named.get(idx)
                        && *name != var.name
                    {
                        let (min, max) = crate::default_bounds(value.unwrap_or(0.0));
                        *var = fx_fea_types::OptimizeVariable { name: name.clone(), min, max, initial: None };
                    }
                    if ui.small_button("×").backing_on_hover_text("Stop varying this parameter").clicked() {
                        remove = Some(i);
                    }
                });
                let unit = params.get(idx).map(|(p, _)| p.unit.trim().to_owned()).unwrap_or_default();
                let suffix = if unit.is_empty() || unit.eq_ignore_ascii_case("none") { String::new() } else { format!(" {unit}") };
                ui.horizontal(|ui| {
                    for (label, value) in [("Min", &mut var.min), ("Max", &mut var.max)] {
                        ui.label(RichText::new(label).size(t.font_small));
                        let mut shown = *value;
                        let field = unit_number(&mut shown, 0.1).suffix(suffix.as_str());
                        if unit_drag_value(ui, field, FeaUnit::from_display(&suffix), Some(session.doc.as_ref())).changed() && shown.is_finite() {
                            *value = shown;
                        }
                    }
                });
            }
            if let Some(i) = remove.filter(|i| *i < st.optimizer.variables.len()) {
                st.optimizer.variables.remove(i);
            }
            let can_add = st.optimizer.variables.len() < fx_fea_types::MAX_OPTIMIZE_VARS && st.optimizer.variables.len() < named.len();
            let tip = format!("Vary another user parameter (up to {})", fx_fea_types::MAX_OPTIMIZE_VARS);
            if ui.add_enabled(can_add, egui::Button::new("+ Parameter").small()).backing_on_hover_text(tip).clicked() {
                st.optimizer.add_variable(&named);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Objective").size(t.font_small));
                let labels: Vec<&str> = OptimizeObjective::ALL.iter().map(|o| objective_label(*o)).collect();
                let mut idx = OptimizeObjective::ALL.iter().position(|o| *o == st.optimizer.objective).unwrap_or(0);
                if solidcraft_ui_kit::dropdown(ui, "fx_fea_opt_objective", &mut idx, &labels).changed()
                    && let Some(o) = OptimizeObjective::ALL.get(idx)
                {
                    st.optimizer.objective = *o;
                }
            });
            ui.horizontal_wrapped(|ui| {
                let draft = &mut st.optimizer;
                limit_row(ui, "Min SF", "Lowest acceptable safety factor", &mut draft.min_safety_factor, crate::DEFAULT_OPTIMIZE_MIN_SF, "");
                limit_row(
                    ui,
                    "Max Disp",
                    "Largest acceptable displacement",
                    &mut draft.max_displacement_mm,
                    crate::DEFAULT_OPTIMIZE_MAX_DISP_MM,
                    " mm",
                );
                limit_row(
                    ui,
                    "Min Freq",
                    "Lowest acceptable first natural frequency (modal studies)",
                    &mut draft.min_first_freq_hz,
                    crate::DEFAULT_OPTIMIZE_MIN_FREQ_HZ,
                    " Hz",
                );
            });
            ui.horizontal(|ui| {
                let range = crate::MIN_PANEL_OPTIMIZE_EVALS..=crate::MAX_PANEL_OPTIMIZE_EVALS;
                ui.label(RichText::new(format!("Max designs ({}–{})", range.start(), range.end())).size(t.font_small));
                ui.add(egui::DragValue::new(&mut st.optimizer.max_evaluations).range(range));
            });
        });
        st.optimizer.max_evaluations = st.optimizer.max_evaluations.clamp(crate::MIN_PANEL_OPTIMIZE_EVALS, crate::MAX_PANEL_OPTIMIZE_EVALS);

        ui.add_space(t.space_2);
        if running {
            let fallback = crate::OptimizeProgress { done: 0, total: st.optimizer.max_evaluations as usize, best_objective: None };
            let progress = st.optimize_progress.unwrap_or(fallback);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Cancel").backing_on_hover_text("Stop the optimization").clicked() {
                    out.cancel = true;
                }
                ui.label(RichText::new(optimize_progress_label(st.optimizer.objective, &progress)).size(t.font_small).color(t.text_dim));
            });
        } else {
            let bounds_ok = !st.optimizer.variables.is_empty() && st.optimizer.variables.iter().all(|v| v.min < v.max);
            let ready = crate::session_readiness(session, study).is_ok() && bounds_ok;
            let tip = "Search the parameters for the best design, rebuilding and solving each one; the design keeps its own values";
            if ui.add_enabled(ready, egui::Button::new("Optimize")).backing_on_hover_text(tip).clicked() {
                out.run = true;
            }
        }
    }
    if let Some(why) = st.optimize_error.as_ref() {
        ui.add(egui::Label::new(RichText::new(why).size(t.font_small).color(t.form_error)).wrap());
    }
    let stale = st.is_optimize_report_stale(session);
    let is_shell = study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some());
    if let Some(report) = st.optimize_report.as_ref().filter(|r| r.study_id == study.id) {
        ui.add_space(t.space_2);
        show_optimize_report(ui, report, stale, is_shell, actions);
    }
}

/// Trust & Diagnostics: the stress-jump indicator, mesh quality, the 3-level mesh study, and the
/// `.vtu` / HTML report exports.
fn show_trust_section(st: &State, study: &FeaStudy, study_ready: bool, ui: &mut egui::Ui, out: &mut TrustActions) {
    let t = Tokens::get();
    let current =
        st.last_result.as_ref().filter(|r| st.status == ResultStatus::UpToDate && st.selected_study_id.as_deref() == Some(r.study_id.as_str()));
    ui.add_space(t.space_4);
    ui.separator();
    ui.label(RichText::new("Trust & Diagnostics").strong().size(t.font_small).color(t.text_dim));
    if let Some(res) = current {
        // A mode shape, a harmonic response, an airflow and a pure thermal solve have no stress,
        // so no stress-jump estimate; a topology layout's 0/1 density steps make one meaningless.
        if res.summary.modal.is_none()
            && res.summary.buckling.is_none()
            && res.summary.harmonic.is_none()
            && res.summary.cfd.is_none()
            && res.summary.topology.is_none()
            && res.summary.drop_test.is_none()
            && !st.is_thermal_only_result()
        {
            show_stress_jump(ui, res.summary.stress_jump.as_ref());
        }
        show_mesh_quality(ui, res.summary.mesh_quality.as_ref(), res.summary.min_scaled_jacobian);
    }

    #[cfg(target_arch = "wasm32")]
    let _ = study_ready;
    let convergible = fx_engine_fea::converge_refusal(&study.analysis).is_none();
    #[cfg(not(target_arch = "wasm32"))]
    if convergible {
        let ready = study_ready && !st.is_running();
        let drop = study.analysis.is_drop_test();
        let label = if drop { "Mesh and time study (9 runs)" } else { "Mesh Study (3-level)" };
        let tip = if drop {
            "Check every body's peaks at three time steps on each of three meshes over the same duration."
        } else if st.probe.is_some() && st.is_overlay_valid() {
            "Solve on Coarse, Medium and Fine meshes and track the stress at the probe"
        } else {
            "Solve on Coarse, Medium and Fine meshes and track the peak stress"
        };
        ui.add_space(t.space_2);
        if ui.add_enabled(ready, egui::Button::new(label)).backing_on_hover_text(tip).clicked() {
            out.converge = true;
        }
    }
    if let Some(why) = st.last_converge_error.as_ref().filter(|_| convergible) {
        ui.add(egui::Label::new(RichText::new(why).size(t.font_small).color(t.form_error)).wrap());
    }
    if let Some(report) = st.current_convergence() {
        ui.add_space(t.space_2);
        show_convergence(ui, report);
    }

    ui.add_space(t.space_2);
    ui.horizontal_wrapped(|ui| {
        let can = current.is_some();
        if ui
            .add_enabled(can && !st.is_exporting_kind(ExportKind::Vtu), egui::Button::new("Export .vtu"))
            .backing_on_hover_text("Save the results for ParaView in the cache's exports folder")
            .clicked()
        {
            out.export_vtu = true;
        }
        // A frame series (transient, PSD, drop test) or mode shapes: every frame in one go.
        let series = current.is_some_and(|r| {
            fx_engine_fea::export_vtu::is_frame_series_summary(&r.summary) || fx_engine_fea::export_vtu::is_mode_summary(&r.summary)
        });
        if series
            && ui
                .add_enabled(can && !st.is_exporting_kind(ExportKind::VtuSeries), egui::Button::new("Export All Frames"))
                .backing_on_hover_text("Save every frame or mode shape as its own .vtu, with a ParaView .pvd collection that plays them in order")
                .clicked()
        {
            out.export_all_frames = true;
        }
        if ui
            .add_enabled(can && !st.is_exporting_kind(ExportKind::Html), egui::Button::new("HTML Report"))
            .backing_on_hover_text("Save a self-contained engineering report in the cache's exports folder")
            .clicked()
        {
            out.export_report = true;
        }
    });
    if let Some(progress) = st.export_progress_label() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(progress).size(t.font_small).color(t.text_dim));
        });
    }
    if let Some(notice) = &st.last_export_notice {
        let color = if st.export_notice_is_error { t.form_error } else { t.text_dim };
        ui.add(egui::Label::new(RichText::new(notice).size(t.font_small).color(color)).wrap());
    }
    show_export_file_buttons(st, ui, out);
}

/// Reveal and Open for the file the export notice reports as saved (desktop only: the browser
/// has no file browser to show it in).
fn show_export_file_buttons(st: &State, ui: &mut egui::Ui, out: &mut TrustActions) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (st, ui, out);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::reveal::{FileAction, Platform};
        if st.revealable_export().is_none() {
            return;
        }
        let platform = Platform::current();
        ui.horizontal(|ui| {
            if ui.small_button(platform.reveal_label()).backing_on_hover_text("Show the saved file in its folder").clicked() {
                out.file_action = Some(FileAction::Reveal);
            }
            if ui.small_button("Open").backing_on_hover_text("Open the saved file with its default app").clicked() {
                out.file_action = Some(FileAction::Open);
            }
        });
    }
}

/// One row of view toggles: overlay, undeformed ghost, isolines, bands, mesh edges, vectors,
/// pins, BC glyphs, probe, path.
fn show_view_toggles(st: &mut State, ui: &mut egui::Ui) {
    let mut changed = false;
    let thermal_only = st.is_thermal_only_result();
    let mode = st.is_mode_result();
    let cfd = st.is_cfd_result();
    ui.horizontal_wrapped(|ui| {
        changed |= ui.toggle_value(&mut st.show_overlay, "Overlay").backing_on_hover_text("Show the result contour on the model").changed();
        if cfd {
            let tip = "Show the paths the air takes around the part, coloured by speed";
            changed |= ui.toggle_value(&mut st.show_streamlines, "Streamlines").backing_on_hover_text(tip).changed();
            if st.is_flowing_result() {
                let (label, tip) = if st.anim_playing {
                    ("Pause", "Hold the streamline arrows where they are")
                } else {
                    ("Play", "Glide the streamline arrows downstream with the flow")
                };
                if ui.button(label).backing_on_hover_text(tip).clicked() {
                    st.set_anim_playing(!st.anim_playing);
                }
            }
        }
        if !thermal_only && !cfd {
            changed |= ui.toggle_value(&mut st.user_show_ghost, "Ghost").backing_on_hover_text("Show the undeformed shape as glass").changed();
        }
        changed |= ui.toggle_value(&mut st.show_isolines, "Isolines").backing_on_hover_text("Draw lines of equal value over the colours").changed();
        let mut banded = st.style == ContourStyle::Banded;
        if ui.toggle_value(&mut banded, "Bands").backing_on_hover_text("Stepped colour bands instead of a smooth ramp").changed() {
            st.style = if banded { ContourStyle::Banded } else { ContourStyle::Smooth };
            changed = true;
        }
        let tip = "Draw the mesh edges over the deformed contour (honouring the section cut and Isolate)";
        changed |= ui.toggle_value(&mut st.show_wireframe, "Mesh Edges").backing_on_hover_text(tip).changed();
        if !mode && !cfd {
            let tip = if thermal_only { "Show heat flux arrows" } else { "Show heat flux or displacement arrows for the field shown" };
            changed |= ui.toggle_value(&mut st.show_vectors, "Vectors").backing_on_hover_text(tip).changed();
        }
        let tip = "Pin the critical value: the minimum safety factor, else the maximum (and a small minimum tag)";
        changed |= ui.toggle_value(&mut st.show_minmax_pins, "Min/Max Pins").backing_on_hover_text(tip).changed();
        changed |= ui.toggle_value(&mut st.show_glyphs, "BCs").backing_on_hover_text("Show supports and loads").changed();
        let mut probe = st.probe_mode;
        if ui.toggle_value(&mut probe, "Probe").backing_on_hover_text("Click the model to read values at a node").changed() {
            st.set_probe_mode(probe);
        }
        let mut path = st.path_mode;
        if ui
            .toggle_value(&mut path, "Path")
            .backing_on_hover_text("Click two points on the model to plot the field along the line between them")
            .changed()
        {
            st.set_path_mode(path);
        }
    });
    if changed {
        st.bump_revision();
    }
}

/// The panel legend: the palette as drawn, Min/Mid/Max ticks, the scale mode (Auto, 98%, Yield,
/// Custom with its range and highlight), Isolate and the palette choice.
fn show_legend(st: &mut State, ui: &mut egui::Ui, overlay: &OverlayMesh) {
    let t = Tokens::get();
    let unit = overlay.unit();
    ui.add_space(t.space_2);
    let title = if unit.is_empty() { overlay.quantity_label().to_owned() } else { format!("{} ({unit})", overlay.quantity_label()) };
    ui.label(RichText::new(title).size(t.font_small).color(t.text));
    if st.diagnostic_legend(overlay.quantity) {
        ui.label(RichText::new("Diagnostic").size(t.font_small).color(t.warning));
    }
    if !overlay.field_available {
        ui.label(RichText::new("This field is not in these results.").size(t.font_small).color(t.warning));
        return;
    }
    let Some(scale) = st.resolved_scale() else { return };
    let (lo, hi) = (scale.low, scale.high);
    let palette = st.palette();
    let bar_size = Vec2::new(ui.available_width().max(120.0), 12.0);
    let (rect, _) = ui.allocate_exact_size(bar_size, egui::Sense::hover());
    let painter = ui.painter();
    let steps = 48usize;
    let step_w = rect.width() / steps as f32;
    for i in 0..steps {
        let u = (i as f32 + 0.5) / steps as f32;
        let x0 = rect.left() + i as f32 * step_w;
        let seg = Rect::from_min_max(pos2(x0, rect.top()), pos2(x0 + step_w + 0.5, rect.bottom()));
        painter.rect_filled(seg, 0.0, solidcraft_theme::srgb(banded_rgb(palette, u, st.style.bands())));
    }
    painter.rect_stroke(rect, 2.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);

    ui.columns(3, |cols| {
        cols[0].label(RichText::new(format!("Min {}", fmt_value(lo))).size(t.font_small).color(t.text_dim));
        cols[1].vertical_centered(|ui| {
            ui.label(RichText::new(format!("Mid {}", fmt_value(0.5 * (lo + hi)))).size(t.font_small).color(t.text_dim));
        });
        cols[2].with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.label(RichText::new(format!("Max {}", fmt_value(hi))).size(t.font_small).color(t.text_dim));
        });
    });

    let mut changed = false;
    let is_sf = overlay.quantity == ResultQuantity::SafetyFactor;
    let can_p98 = !is_sf && overlay.field_p98.is_some();
    let can_yield = !is_sf && overlay.quantity.supports_yield_cap() && st.body_yields.min_mpa().is_some();
    let active_mode = st.effective_scale_mode(overlay.quantity);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Scale").size(t.font_small).color(t.text_dim));
        let choices = [
            (ScaleMode::Auto, true, "The field's own minimum and maximum"),
            (ScaleMode::Percentile98, can_p98, "Stop at the 98th percentile so one sharp corner does not wash out the rest"),
            (ScaleMode::YieldCap, can_yield, "Stop at the yield strength; yielded regions glow magenta"),
            (ScaleMode::Custom { low: lo, high: hi }, true, "Type your own range"),
        ];
        for (mode, enabled, tip) in choices {
            let on = std::mem::discriminant(&active_mode) == std::mem::discriminant(&mode);
            let chip = ui.add_enabled(enabled, egui::Button::selectable(on, RichText::new(mode.label()).size(t.font_small)));
            if chip.backing_on_hover_text(tip).clicked() && !on {
                st.set_scale_mode_for(overlay.quantity, mode);
                changed = true;
            }
        }
        let tip = if overlay.quantity == ResultQuantity::Density {
            "Dim the material lighter than the solid threshold so only the solid layout stays coloured"
        } else {
            "Dim values outside the selected range."
        };
        changed |= ui.toggle_value(&mut st.iso_clip, RichText::new("Isolate").size(t.font_small)).backing_on_hover_text(tip).changed();
    });
    if overlay.quantity == ResultQuantity::Density {
        changed |= show_solid_threshold(st, ui);
    }
    if let ScaleMode::Custom { mut low, mut high } = st.effective_scale_mode(overlay.quantity) {
        ui.horizontal_wrapped(|ui| {
            let speed = f64::from(((high - low).abs() * 0.01).max(1e-6));
            ui.label(RichText::new("Min").size(t.font_small).color(t.text_dim));
            let unit = FeaUnit::from_display(overlay.unit());
            let ra = unit_drag_value(ui, egui::DragValue::new(&mut low).speed(speed), unit, None);
            ui.label(RichText::new("Max").size(t.font_small).color(t.text_dim));
            let rb = unit_drag_value(ui, egui::DragValue::new(&mut high).speed(speed), unit, None);
            if (ra.changed() || rb.changed()) && low.is_finite() && high.is_finite() {
                st.set_custom_scale_for(overlay.quantity, low, high);
                changed = true;
            }
            changed |= ui
                .checkbox(&mut st.custom_highlight, RichText::new("Highlight > Max").size(t.font_small))
                .backing_on_hover_text("Colour values past the range magenta")
                .changed();
        });
    }
    if !is_sf {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Palette").size(t.font_small).color(t.text_dim));
            for choice in PaletteChoice::ALL {
                let on = st.palette_choice == *choice;
                if ui.selectable_label(on, RichText::new(choice.label()).size(t.font_small)).clicked() && !on {
                    st.palette_choice = *choice;
                    changed = true;
                }
            }
        });
    }
    if changed {
        st.bump_revision();
    }
}

/// The label of the solid-threshold slider: `Solid Threshold (ρ >= 0.45)`.
#[must_use]
pub fn solid_threshold_label(threshold: f32) -> String {
    format!("Solid Threshold (ρ >= {:.2})", tidy_solid_threshold(Some(threshold)))
}

/// The solid threshold of a density view (used while Isolate is on). Returns whether it changed.
fn show_solid_threshold(st: &mut State, ui: &mut egui::Ui) -> bool {
    let t = Tokens::get();
    let mut changed = false;
    ui.label(RichText::new(solid_threshold_label(st.solid_threshold)).size(t.font_small).color(t.text_dim));
    ui.add_enabled_ui(st.iso_clip, |ui| {
        let mut v = f64::from(tidy_solid_threshold(Some(st.solid_threshold)));
        let range = f64::from(SOLID_THRESHOLD_RANGE.0)..=f64::from(SOLID_THRESHOLD_RANGE.1);
        let resp = solidcraft_ui_kit::slider(ui, &mut v, range, Slider { format: format_density, ..Default::default() });
        if resp.changed() && v.is_finite() {
            st.solid_threshold = tidy_solid_threshold(Some(v as f32));
            changed = true;
        }
        resp.backing_on_hover_text("Material at least this dense reads as solid; turn Isolate on to dim the rest");
    });
    changed
}

fn format_density(v: f64) -> String {
    format!("{v:.2}")
}

/// Under every results view's legend: the section plane row, the probe readout and the path plot.
fn show_inspect_tools(st: &mut State, ui: &mut egui::Ui, has_frames: bool) {
    let t = Tokens::get();
    if st.show_overlay && has_frames && st.cached_overlay.is_some() {
        show_section_controls(st, ui);
    }
    if let Some(hit) = st.probe.clone() {
        show_probe_readout(st, ui, &hit);
    } else if st.probe_mode && has_frames {
        ui.label(RichText::new("Click the model to probe a node.").size(t.font_small).color(t.text_dim));
    }
    if has_frames && (st.path_mode || st.path_start.is_some()) {
        show_path_plot(st, ui);
    }
}

/// The text over the section slider: the plane's coordinate on `overlay`, `X = 60.0 mm`.
#[must_use]
pub fn section_position_text(overlay: &OverlayMesh, cut: SectionCut) -> Option<String> {
    let plane = section_plane(overlay, cut)?;
    Some(format!("{} = {} mm", cut.axis.label(), fmt_mm1(plane.cut)))
}

/// Millimetres to one decimal (`—` when not finite).
fn fmt_mm1(v: f32) -> String {
    if v.is_finite() { format!("{v:.1}") } else { "—".to_owned() }
}

/// The section row: `Off | X | Y | Z`, and while a plane cuts: Flip and the plane's position
/// (a share of the part's size along the axis, with its coordinate in millimetres).
fn show_section_controls(st: &mut State, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let mut cut = st.section;
    ui.horizontal_wrapped(|ui| {
        // A CFD result's cut shows the flow field through the plane (its caps carry the
        // velocity, pressure or temperature of the volume where the result has them).
        let label = if st.is_cfd_result() { "Flow Cut Plane:" } else { "Section:" };
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
        for axis in SectionAxis::ALL {
            let on = cut.axis == *axis;
            let tip = if *axis == SectionAxis::Off { "Show the whole part" } else { "Cut the part open across this axis to see the results inside" };
            if ui.selectable_label(on, RichText::new(axis.label()).size(t.font_small)).backing_on_hover_text(tip).clicked() && !on {
                cut.axis = *axis;
            }
        }
        if cut.is_active() {
            ui.toggle_value(&mut cut.flip, RichText::new("Flip").size(t.font_small)).backing_on_hover_text("Keep the other side of the plane");
        }
    });
    if cut.is_active() {
        if let Some(text) = st.cached_overlay.as_ref().and_then(|o| section_position_text(o, cut)) {
            ui.label(RichText::new(text).size(t.font_small).color(t.text));
        }
        let mut pct = f64::from(if cut.fraction.is_finite() { cut.fraction.clamp(0.0, 1.0) } else { 0.5 }) * 100.0;
        let slider_opts = Slider { format: format_pct, ..Default::default() };
        if solidcraft_ui_kit::slider(ui, &mut pct, 0.0..=100.0, slider_opts).changed() && pct.is_finite() {
            cut.fraction = (pct * 0.01).clamp(0.0, 1.0) as f32;
        }
    }
    st.set_section(cut);
}

/// Size of the inline path plot.
pub const PATH_PLOT_SIZE: Vec2 = Vec2::new(240.0, 115.0);

/// The path plot's points inside `rect`: X = distance from A (`0 .. L`), Y = value (rising
/// upwards, over the samples' own range). Samples with a non-finite value or distance are left out.
#[must_use]
pub fn path_plot_points(samples: &[PathSample], rect: Rect) -> Vec<egui::Pos2> {
    let finite = |s: &&PathSample| s.dist_mm.is_finite() && s.value.is_finite();
    let len = samples.iter().filter(finite).map(|s| f64::from(s.dist_mm)).fold(0.0, f64::max);
    let span = if len > 0.0 { len } else { 1.0 };
    let (lo, hi) = chart_range(samples.iter().filter(finite).map(|s| f64::from(s.value)));
    let plot = rect.shrink(LOAD_CURVE_PAD);
    samples
        .iter()
        .filter(finite)
        .map(|s| {
            let fx = (f64::from(s.dist_mm).max(0.0) / span) as f32;
            let fy = ((f64::from(s.value) - lo) / (hi - lo)) as f32;
            pos2(plot.left() + fx * plot.width(), plot.bottom() - fy * plot.height())
        })
        .collect()
}

/// What the path plot's readout says: the smallest, mean and largest value along the path and its length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathSummary {
    pub min: f32,
    pub mean: f32,
    pub max: f32,
    pub len_mm: f32,
}

/// The summary of the finite `samples` (`None` when none is finite).
#[must_use]
pub fn path_summary(samples: &[PathSample]) -> Option<PathSummary> {
    let mut n = 0usize;
    let (mut min, mut max, mut sum, mut len_mm) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f64, 0.0f32);
    for s in samples.iter().filter(|s| s.value.is_finite()) {
        n += 1;
        min = min.min(s.value);
        max = max.max(s.value);
        sum += f64::from(s.value);
        if s.dist_mm.is_finite() {
            len_mm = len_mm.max(s.dist_mm);
        }
    }
    (n > 0).then(|| PathSummary { min, mean: (sum / n as f64) as f32, max, len_mm })
}

/// The path plot card: its title and Clear, the plot of the field from A to B with its axes,
/// and the Min / Mean / Max readout; a hint while a point is still to be picked.
fn show_path_plot(st: &mut State, ui: &mut egui::Ui) {
    let t = Tokens::get();
    let (quantity, mode_shape) = st.cached_overlay.as_ref().map_or((st.quantity, false), |o| (o.quantity, o.frame.is_mode));
    let text = |v: f32| fmt_quantity(quantity, mode_shape, v);
    let mut clear = false;
    ui.add_space(t.space_4);
    egui::Frame::new().fill(t.panel_header).stroke(Stroke::new(1.0, t.accent)).corner_radius(t.radius_sm).inner_margin(t.space_6).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Path Plot (A → B)").strong().size(t.font_small).color(t.accent));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if st.path_start.is_some() && ui.small_button("Clear").clicked() {
                    clear = true;
                }
            });
        });
        let samples = &st.path_samples;
        if samples.len() < 2 {
            let hint = match (st.path_start, st.path_end) {
                (None, _) => "Click the model to pick point A.",
                (Some(_), None) => "Click the model to pick point B.",
                (Some(_), Some(_)) => "This field has no values along the path.",
            };
            ui.label(RichText::new(hint).size(t.font_small).color(t.text_dim));
            return;
        }
        let (rect, resp) = ui.allocate_exact_size(PATH_PLOT_SIZE, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, t.radius_sm, t.overlay);
        let plot = rect.shrink(LOAD_CURVE_PAD);
        let axis = Stroke::new(1.0, t.border);
        painter.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
        painter.line_segment([plot.left_bottom(), plot.left_top()], axis);
        let summary = path_summary(samples);
        let (lo, hi) = chart_range(samples.iter().map(|s| f64::from(s.value)));
        if let Some(sum) = summary {
            let fy = ((f64::from(sum.mean) - lo) / (hi - lo)) as f32;
            let y = plot.bottom() - fy.clamp(0.0, 1.0) * plot.height();
            painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(0.5, t.text_dim));
        }
        let points = path_plot_points(samples, rect);
        painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, t.accent)));
        for p in &points {
            painter.circle_filled(*p, 1.6, t.accent);
        }
        let small = egui::FontId::proportional(t.font_small);
        painter.text(plot.left_top(), egui::Align2::LEFT_BOTTOM, text(hi as f32), small.clone(), t.text_dim);
        painter.text(plot.left_bottom(), egui::Align2::LEFT_TOP, format!("A  {}", text(lo as f32)), small.clone(), t.text_dim);
        let len = summary.map_or(0.0, |s| s.len_mm);
        painter.text(plot.right_bottom(), egui::Align2::RIGHT_TOP, format!("B  {} mm", fmt_mm1(len)), small, t.text_dim);
        resp.backing_on_hover_text(
            "The field along the straight line from A to B, read at the surface node nearest each of 32 points; the faint line is the mean",
        );
        if let Some(sum) = summary {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Min {} | Mean {} | Max {}  (L = {} mm)",
                        text(sum.min),
                        text(sum.mean),
                        text(sum.max),
                        fmt_mm1(sum.len_mm)
                    ))
                    .size(t.font_small)
                    .color(t.text),
                )
                .wrap(),
            );
        }
    });
    if clear {
        st.clear_path();
    }
}

/// Values at the probed node, with a Clear button.
fn show_probe_readout(st: &mut State, ui: &mut egui::Ui, hit: &ProbeHit) {
    let t = Tokens::get();
    let r = &hit.readout;
    let modal = st.active_frame().is_mode;
    let (thermal_only, thermal) = (st.is_thermal_only_result(), st.has_thermal_result());
    let mut clear = false;
    ui.add_space(t.space_4);
    egui::Frame::new().fill(t.panel_header).stroke(Stroke::new(1.0, t.accent)).corner_radius(t.radius_sm).inner_margin(t.space_6).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Probe · node {}", hit.vertex)).strong().size(t.font_small).color(t.accent));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    clear = true;
                }
            });
        });
        let line = |ui: &mut egui::Ui, label: &str, value: String| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(value).size(t.font_small).color(t.text));
                });
            });
        };
        let opt = |v: Option<f32>, unit: &str| v.map_or_else(|| "—".to_owned(), |v| format!("{} {unit}", fmt_value(v)).trim_end().to_owned());
        let thermal_line = |ui: &mut egui::Ui| {
            line(ui, "Temperature", r.temperature_c.map_or_else(|| "—".to_owned(), fmt_temperature));
            line(ui, "Heat flux", r.heat_flux_w_m2.map_or_else(|| "—".to_owned(), fmt_heat_flux));
        };
        line(ui, hit.quantity.label_for(modal), fmt_quantity(hit.quantity, modal, hit.value));
        if st.is_cfd_result() {
            // A CFD result carries the airflow at the wall (and the solid's temperature with
            // conjugate heat transfer), no stress.
            line(ui, "Velocity", opt(r.velocity_m_s, "m/s"));
            line(ui, "Pressure", opt(r.pressure_pa, "Pa"));
            if r.temperature_c.is_some() {
                line(ui, "Temperature", r.temperature_c.map_or_else(|| "—".to_owned(), fmt_temperature));
            }
            return;
        }
        if thermal_only {
            thermal_line(ui);
            return;
        }
        if modal {
            // A mode shape is normalised: its displacements have no size, and it has no stress.
            if let Some(d) = r.disp_mm {
                line(ui, "ux / uy / uz (norm)", format!("{} / {} / {}", fmt_value(d[0]), fmt_value(d[1]), fmt_value(d[2])));
            }
            line(ui, "Amplitude", opt(r.disp_mag_mm, ""));
            return;
        }
        if st.is_harmonic_result() {
            // A harmonic frame carries the response amplitudes only (no stress).
            if let Some(d) = r.disp_mm {
                line(ui, "|ux| / |uy| / |uz|", format!("{} / {} / {} mm", fmt_value(d[0]), fmt_value(d[1]), fmt_value(d[2])));
            }
            line(ui, "Amplitude |u|", opt(r.disp_mag_mm, "mm"));
            return;
        }
        line(ui, "von Mises (avg)", opt(r.von_mises_avg_mpa, "MPa"));
        line(ui, "von Mises (unavg)", opt(r.von_mises_unavg_mpa, "MPa"));
        if let Some(d) = r.disp_mm {
            line(ui, "ux / uy / uz", format!("{} / {} / {} mm", fmt_value(d[0]), fmt_value(d[1]), fmt_value(d[2])));
        }
        line(ui, "|u|", opt(r.disp_mag_mm, "mm"));
        line(ui, "σ1", opt(r.principal_max_mpa, "MPa"));
        line(ui, "σ3", opt(r.principal_min_mpa, "MPa"));
        let sf = if !st.allows_strength_fields() { "withheld".to_owned() } else { r.safety_factor.map_or_else(|| "—".to_owned(), fmt_value) };
        line(ui, "Safety factor", sf);
        if let Some(peeq) = r.plastic_strain_pct {
            line(ui, "Plastic strain (PEEQ)", fmt_quantity(ResultQuantity::PlasticStrain, false, peeq));
        }
        if let Some(p) = r.contact_pressure_mpa {
            line(ui, "Contact pressure", fmt_quantity(ResultQuantity::ContactPressure, false, p));
        }
        if let Some(life) = r.fatigue_log_life {
            line(ui, "Fatigue life", fmt_quantity(ResultQuantity::FatigueLogLife, false, life));
        }
        if let Some(d) = r.fatigue_damage {
            line(ui, "Fatigue damage", fmt_value(d));
        }
        if let Some(f) = r.fatigue_sf {
            line(ui, "Fatigue SF (design life)", fmt_value(f));
        }
        if thermal {
            thermal_line(ui);
        }
    });
    if clear {
        st.probe = None;
        st.bump_revision();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::probe_vertex;
    use solidcraft_engine::schema::ParamCheck;

    /// One frame of the mesh's `Size (mm):` field (a real `scalar_editor`), with the given input events.
    fn run_size_field(ctx: &egui::Context, size_m: &mut f64, events: Vec<egui::Event>) {
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            scalar_editor(ui, "Size (mm):", size_m, 1e3, 0.05, FeaUnit::Mm);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_millimetre_field_reads_typed_units_and_rejects_the_wrong_dimension() {
        let ctx = egui::Context::default();
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        // Types `text` into the field and presses Enter: the field is laid out, Tab focuses its
        // DragValue (the only focusable widget), the text is typed, then Enter commits it.
        let type_and_commit = |size_m: &mut f64, text: &str| {
            run_size_field(&ctx, size_m, Vec::new());
            run_size_field(&ctx, size_m, vec![key(egui::Key::Tab)]);
            let before = *size_m;
            for c in text.chars() {
                run_size_field(&ctx, size_m, vec![egui::Event::Text(c.to_string())]);
                assert_eq!(*size_m, before);
            }
            run_size_field(&ctx, size_m, vec![key(egui::Key::Enter)]);
        };
        let mut size_m = 0.001;
        type_and_commit(&mut size_m, "2 in");
        assert!((size_m - 0.0508).abs() < 1e-12, "2 in should store 50.8 mm, got {} m", size_m);
        // A force typed into a length field is refused, so the stored length does not change.
        type_and_commit(&mut size_m, "5 N");
        assert!((size_m - 0.0508).abs() < 1e-12, "5 N must be refused, stored {} m", size_m);
        let original = 0.001_234_567_89;
        size_m = original;
        type_and_commit(&mut size_m, "");
        run_size_field(&ctx, &mut size_m, Vec::new());
        assert_eq!(size_m, original, "leaving an untouched mesh size must preserve its precision");

        // A point in millimetres can require more than one row at full precision.
        let mut through = [original, -original, 0.012_345_678_912_345];
        let (_, texts) = body_frame(|ui, _| {
            let width = ui.available_width();
            assert!(!vec3_editor(ui, "Through", "mm", &mut through, 1e3, 1.0));
            assert!(ui.min_rect().width() <= width + 0.5);
        });
        for value in through {
            assert!(texts.contains(&(value * 1e3).to_string()), "{texts:?}");
        }
    }

    #[test]
    fn the_buckling_note_is_not_repeated_in_the_warnings_list() {
        let mut res = crate::tests_support::sample_completed_buckling("b", "Bar", &[2.0, 3.0], Vec::new());
        let note = res.summary.buckling.as_ref().map(|b| b.conservative_warning.clone()).unwrap_or_default();
        assert!(!note.is_empty());
        res.summary.warnings = vec![note.clone(), "Mesh is coarse".into(), "Mesh is coarse".into()];
        res.inferred_face_warnings = vec![BUCKLING_CONSERVATIVE_NOTE.into()];
        assert_eq!(result_warnings(&res), vec!["Mesh is coarse".to_owned()]);
        // Without a buckling summary the same text is an ordinary warning.
        res.summary.buckling = None;
        assert_eq!(result_warnings(&res).len(), 3);
    }

    #[test]
    fn every_study_type_name_shows_in_full() {
        // Every kind, picked, draws its group and kind rows inside the panel's width: no chip
        // runs off the right edge.
        for kind in StudyKind::ALL {
            let ctx = egui::Context::default();
            let mut idx = kind.index();
            let width = PANEL_WIDTH - 40.0;
            let mut used = 0.0;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(width);
                let left = ui.min_rect().left();
                let r = ui.scope(|ui| assert!(!study_type_picker(ui, "Type:", &mut idx))).response.rect;
                used = r.right() - left;
            });
            out.textures_delta.clear();
            assert_eq!(idx, kind.index());
            assert!(used <= width + 0.5, "{kind:?}: {used} > {width}");
        }
        assert!(STUDY_TYPES.contains(&"Thermal Stress") && STUDY_TYPES.contains(&"Transient"));
    }

    #[test]
    fn the_study_picker_groups_every_kind_once_and_picks_a_groups_first_kind() {
        let mut seen: Vec<StudyKind> = StudyCategory::ALL.iter().flat_map(|c| c.kinds().iter().copied()).collect();
        assert_eq!(seen.len(), StudyKind::ALL.len(), "every kind in exactly one group");
        seen.sort_by_key(|k| k.index());
        seen.dedup();
        assert_eq!(seen.len(), StudyKind::ALL.len());
        for kind in StudyKind::ALL {
            assert!(StudyCategory::of(*kind).kinds().contains(kind));
        }
        assert_eq!(StudyCategory::Structural.kinds(), [StudyKind::Static, StudyKind::Nonlinear, StudyKind::Buckling, StudyKind::Topology]);
        assert_eq!(StudyCategory::Dynamics.kinds(), [StudyKind::Modal, StudyKind::Harmonic, StudyKind::RandomPsd, StudyKind::DropTest]);
        assert_eq!(StudyCategory::Thermal.kinds(), [StudyKind::Thermal, StudyKind::ThermalStress, StudyKind::TransientThermal]);
        assert_eq!(StudyCategory::Fluids.kinds(), [StudyKind::Cfd]);
        // Picking the current kind's group keeps it; another group switches to its first kind.
        assert_eq!(StudyCategory::Structural.pick(StudyKind::Topology), StudyKind::Topology);
        assert_eq!(StudyCategory::Dynamics.pick(StudyKind::Topology), StudyKind::Modal);
        assert_eq!(StudyCategory::Thermal.pick(StudyKind::Cfd), StudyKind::Thermal);
        assert_eq!(StudyCategory::Fluids.pick(StudyKind::Static), StudyKind::Cfd);
        assert_eq!(StudyCategory::Dynamics.pick(StudyKind::DropTest), StudyKind::DropTest);
        assert_eq!(StudyCategory::ALL.map(StudyCategory::label), ["Structural", "Dynamics", "Thermal", "Fluids"]);
    }

    /// A bar with one static study `tpl`: a fixed end and a force on the other.
    fn bar_study_session() -> Session {
        let mut s = bar_session();
        let constraints = vec![named_bc(0, "F1:-x")];
        let loads = vec![named_load(0, "F1:+x")];
        s.execute("sim.study.create", &json!({"id": "tpl", "name": "Tpl", "body": "Bar", "constraints": constraints, "loads": loads})).unwrap();
        s
    }

    fn first_study(s: &Session) -> FeaStudy {
        fx_engine_fea::load_studies(&s.doc).studies.remove(0)
    }

    #[test]
    fn templates_set_the_analysis_and_material_but_keep_the_setup_and_faces() {
        let s = bar_study_session();
        let mut study = first_study(&s);
        let constraints = study.constraints.clone();
        let loads = study.loads.clone();
        study.use_cad_material = true;
        for template in StudyTemplate::ALL {
            let TemplateUpdate { params, materials } = template_update(&s, &study, template);
            assert_eq!(params["id"], json!(study.id));
            assert!(
                params.get("constraints").is_none() && params.get("loads").is_none() && params.get("body").is_none(),
                "{template:?} keeps the setup"
            );
            let analysis: WireAnalysisType = serde_json::from_value(params["analysis"].clone()).unwrap();
            assert_eq!(StudyKind::of(&analysis), template.kind());
            match template.material_preset() {
                // The bar has no material in the design, so the template's is set, and named.
                Some(_) => {
                    let m: WireMaterial = serde_json::from_value(params["material"].clone()).unwrap();
                    assert!(m.density_kg_m3.is_some_and(|d| d > 0.0) && m.conductivity_w_m_k.is_some_and(|k| k > 0.0));
                    assert!(m.specific_heat_j_kg_k.is_some_and(|c| c > 0.0));
                    assert_eq!(params["use_cad_material"], json!(false));
                    assert_eq!(materials, [("Bar".to_owned(), m.name)]);
                }
                None => assert!(params.get("material").is_none() && materials.is_empty()),
            }
        }
        // Until round 4 this test asked for the template's material whatever the design said: an ABS part
        // set up with the drop template was solved as steel without a word. The design's material now stays.
        let mut with_cad = bar_study_session();
        with_cad.execute("material.assign", &json!({"bodies": ["Bar"], "material": "ABS Plastic"})).unwrap();
        for template in StudyTemplate::ALL {
            let TemplateUpdate { params, materials } = template_update(&with_cad, &study, template);
            assert!(params.get("material").is_none() && params.get("use_cad_material").is_none() && materials.is_empty(), "{template:?}: {params}");
            with_cad.execute("sim.study.update", &params).unwrap();
            assert_eq!(crate::solve_material(&with_cad, &first_study(&with_cad)).name, "ABS Plastic", "{template:?}");
        }
        let a = StudyTemplate::DropOneMetre.analysis();
        let WireAnalysisType::DropTest { drop_height_m, floor_normal, duration_s, .. } = a else { panic!("{a:?}") };
        assert_eq!((drop_height_m, floor_normal, duration_s), (1.0, [0.0, 0.0, 1.0], 0.002));
        let a = StudyTemplate::HeatsinkCht.analysis();
        let WireAnalysisType::CfdFlow { mode, flow_axis, inlet_velocity_m_s, max_steps, thermal_coupling, inlet_temp_c, solid_heat_power_w, .. } = a
        else {
            panic!("{a:?}")
        };
        assert_eq!((mode, flow_axis), (WireFlowMode::External, WireFlowAxis::PlusX));
        assert_eq!(max_steps, HEATSINK_TEMPLATE_STEPS, "room for the running means to settle, not the general default");
        assert!(max_steps > fx_fea_types::default_cfd_max_steps());
        assert_eq!((inlet_velocity_m_s, thermal_coupling, inlet_temp_c, solid_heat_power_w), (2.0, true, 20.0, 10.0));
        let m: WireMaterial = serde_json::from_value(template_update(&s, &study, StudyTemplate::HeatsinkCht).params["material"].clone()).unwrap();
        assert_eq!((m.density_kg_m3, m.conductivity_w_m_k, m.specific_heat_j_kg_k), (Some(2700.0), Some(167.0), Some(896.0)));
        let a = StudyTemplate::LightTopology.analysis();
        let WireAnalysisType::TopologyOpt { volume_fraction, penalty, preserve_bc_regions, .. } = a else { panic!("{a:?}") };
        assert_eq!((volume_fraction, penalty, preserve_bc_regions), (0.40, 3.0, true));
        let a = StudyTemplate::BoltPreload.analysis();
        let WireAnalysisType::NonlinearStatic { nonlinear_geometry, initial_increment, .. } = a else { panic!("{a:?}") };
        assert_eq!((nonlinear_geometry, initial_increment), (false, 0.25));
        assert_eq!(TEMPLATE_CHOICES.len(), StudyTemplate::ALL.len() + 1);

        // Applied through the engine, each template keeps the study's supports and loads.
        let mut s = bar_study_session();
        for template in StudyTemplate::ALL {
            let study = first_study(&s);
            let update = template_update(&s, &study, template);
            s.execute("sim.study.update", &update.params).unwrap();
            let after = first_study(&s);
            assert_eq!(StudyKind::of(&after.analysis), template.kind(), "{template:?}");
            assert_eq!((&after.constraints, &after.loads), (&constraints, &loads), "{template:?}");
        }
    }

    /// The template's material is for a body without a usable one only: of the design's, or the study's own
    /// where that is in use. What it sets is named in the panel.
    #[test]
    fn a_template_sets_a_material_only_where_its_analysis_lacks_one() {
        let mut s = bar_study_session();
        let solved = |s: &Session| crate::solve_materials(s, &first_study(s)).into_iter().map(|(_, m)| m.name).collect::<Vec<_>>();
        let apply = |s: &mut Session, template: StudyTemplate| {
            let update = template_update(s, &first_study(s), template);
            s.execute("sim.study.update", &update.params).unwrap();
            assert_eq!(crate::material_gap_of(&first_study(s), &crate::solve_material(s, &first_study(s))), None, "{template:?}");
            update.materials
        };
        // The study's own material, picked in the panel, stays where the design has none.
        s.execute("sim.study.update", &json!({"id": "tpl", "material": preset_material(2), "use_cad_material": false})).unwrap();
        for template in StudyTemplate::ALL {
            assert_eq!((apply(&mut s, template), solved(&s)), (vec![], vec!["Titanium Ti-6Al-4V".to_owned()]), "{template:?}");
        }
        // One without the data the heatsink needs: the design's takes over if it has it, else the template's.
        let bare = WireMaterial { name: "Bare".into(), conductivity_w_m_k: None, ..preset_material(0) };
        let set = |s: &mut Session| s.execute("sim.study.update", &json!({"id": "tpl", "material": bare, "use_cad_material": false})).unwrap();
        set(&mut s);
        assert_eq!(apply(&mut s, StudyTemplate::DropOneMetre), [], "a drop needs no conductivity");
        assert_eq!(apply(&mut s, StudyTemplate::HeatsinkCht), [("Bar".to_owned(), "Aluminum 6061-T6".to_owned())]);
        set(&mut s);
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Copper"})).unwrap();
        assert_eq!(apply(&mut s, StudyTemplate::HeatsinkCht), [("Bar".to_owned(), "Copper".to_owned())]);
        assert_eq!(solved(&s), ["Copper"]);
        // Wood has no isotropic elastic data.
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Oak"})).unwrap();
        assert_eq!(apply(&mut s, StudyTemplate::DropOneMetre), [("Bar".to_owned(), "Structural Steel".to_owned())]);
        assert_eq!(template_notice(&[]), None);
        assert_eq!(
            template_notice(&[("Bar".to_owned(), "Structural Steel".to_owned())]).as_deref(),
            Some("The template set the material, because data this study needs was missing: Bar: Structural Steel")
        );
    }

    /// A part of the design's Aluminum, set up as a new study with the bracket template and solved: its tip
    /// moves F L³ / (3 E I) with E = 68.9 GPa, and not the third of it that the template's steel would give.
    /// 200 mm of 10 mm square bar, whose shear and clamp change that by less than 1%. Needs the solver
    /// program, found as `sim.solve` finds it.
    #[test]
    fn a_template_solves_with_the_designs_aluminium() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 200, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "tpl", "name": "Tpl", "body": "Bar", "use_cad_material": true,
                "mesh": {"target_size_m": 0.005, "quadratic": true},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -20.0]}]
            }),
        )
        .unwrap();
        let update = template_update(&s, &first_study(&s), StudyTemplate::BracketStress);
        assert_eq!(update.materials, []);
        s.execute("sim.study.update", &update.params).unwrap();
        let cache = std::env::temp_dir().join(format!("fx-ui-fea-template-{}", std::process::id()));
        let result = s.execute("sim.solve", &json!({"study_id": "tpl", "cache_dir": cache})).unwrap();
        let tip = result["summary"]["max_displacement_m"].as_f64().unwrap();
        let (length_cubed, inertia) = (0.2 * 0.2 * 0.2, 1e-8 / 12.0);
        let exact = 20.0 * length_cubed / (3.0 * 68.9e9 * inertia);
        eprintln!("Template on the design's Aluminum: tip {tip:e} m, F L³ / 3 E I = {exact:e} m ({:+.2}%)", 100.0 * (tip / exact - 1.0));
        assert!((tip / exact - 1.0).abs() < 0.02, "tip {tip}, exact {exact}");
        let notes = result["summary"]["notes"].to_string();
        assert!(!notes.contains("in the design") && notes.contains("Aluminum means 6061-T6"), "{notes}");
        let _ = std::fs::remove_dir_all(cache);
    }

    /// A study of several bodies: each body on its own.
    #[test]
    fn a_template_keeps_each_bodys_own_material() {
        let mut s = bar_session();
        s.execute("solid.box", &json!({"length": 20, "width": 10, "height": 10, "corner": [200, 0, 0], "body_name": "Pin"})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let live = fx_engine_fea::assembly::list_live_bodies(&s.doc, &s.model.state());
        let bodies: Vec<_> = live.iter().map(|e| json!({"key": e.key, "use_cad_material": true})).collect();
        s.execute("sim.study.create", &json!({"id": "two", "name": "Two", "body": "Bar", "bodies": bodies})).unwrap();
        let update = template_update(&s, &first_study(&s), StudyTemplate::BracketStress);
        assert_eq!(update.materials, [("Pin".to_owned(), "Structural Steel".to_owned())]);
        s.execute("sim.study.update", &update.params).unwrap();
        let of: BTreeMap<String, String> = crate::solve_materials(&s, &first_study(&s)).into_iter().map(|(b, m)| (b, m.name)).collect();
        assert_eq!((of["Bar"].as_str(), of["Pin"].as_str()), ("Aluminum", "Structural Steel"));
        // Applied again it changes nothing.
        assert!(template_update(&s, &first_study(&s), StudyTemplate::BracketStress).materials.is_empty());
    }

    #[test]
    fn a_missing_conductivity_blocks_thermal_kinds_and_one_click_defaults_fix_it() {
        let mut s = bar_study_session();
        let id = first_study(&s).id;
        s.execute("sim.study.update", &json!({"id": id, "use_cad_material": false})).unwrap();
        let bare = WireMaterial {
            name: "Bare".into(),
            young_pa: 100e9,
            poisson: 0.3,
            density_kg_m3: None,
            yield_pa: None,
            conductivity_w_m_k: None,
            thermal_expansion_1_k: None,
            reference_temp_c: None,
            hardening_modulus_pa: None,
            specific_heat_j_kg_k: None,
        };
        s.execute("sim.study.update", &json!({"id": id, "material": bare})).unwrap();
        let thermal = |s: &mut Session, kind: StudyKind| {
            let study = first_study(s);
            s.execute("sim.study.update", &kind_switch_params(&study, kind)).unwrap();
            if kind == StudyKind::Cfd {
                let mut a = WireAnalysisType::cfd_default();
                if let WireAnalysisType::CfdFlow { thermal_coupling, solid_heat_power_w, .. } = &mut a {
                    *thermal_coupling = true;
                    *solid_heat_power_w = 5.0;
                }
                s.execute("sim.study.update", &json!({"id": study.id, "analysis": a})).unwrap();
            }
            first_study(s)
        };
        for kind in [StudyKind::Thermal, StudyKind::ThermalStress, StudyKind::TransientThermal, StudyKind::Cfd] {
            let study = thermal(&mut s, kind);
            let m = crate::solve_material(&s, &study);
            assert!(crate::needs_conductivity(&study), "{kind:?}");
            let gap = crate::material_gap(&study, m.density_kg_m3, m.conductivity_w_m_k);
            let expect = if kind == StudyKind::TransientThermal { crate::MaterialGap::Density } else { crate::MaterialGap::Conductivity };
            assert_eq!(gap, Some(expect), "{kind:?}");
            if kind == StudyKind::Cfd {
                let err = crate::session_readiness(&s, &study).unwrap_err();
                assert!(err.contains("conductivity"), "{err}");
                assert_eq!(not_ready_hint(&study, gap), "Needs a thermal conductivity");
            }
            // One click fills density, conductivity and specific heat as the study's own material.
            for (_, preset) in MATERIAL_FIXES {
                let params = material_fix_params(&study, &m, preset);
                s.execute("sim.study.update", &params).unwrap();
                let after = first_study(&s);
                assert!(!after.use_cad_material);
                let m2 = crate::solve_material(&s, &after);
                assert_eq!(crate::material_gap(&after, m2.density_kg_m3, m2.conductivity_w_m_k), None, "{kind:?}");
                assert_eq!((m2.young_pa, m2.name.as_str()), (100e9, "Bare"), "the elastic data stay");
                assert!(m2.specific_heat_j_kg_k.is_some_and(|c| c > 0.0));
                s.execute("sim.study.update", &json!({"id": id, "material": bare})).unwrap();
            }
        }
        // Without coupling, CFD needs no conductivity; a static study needs neither.
        let study = thermal(&mut s, StudyKind::Cfd);
        let mut plain = study.clone();
        plain.analysis = WireAnalysisType::cfd_default();
        assert!(!crate::needs_conductivity(&plain) && crate::material_gap(&plain, None, None).is_none());
        let study = thermal(&mut s, StudyKind::Static);
        assert!(crate::material_gap(&study, None, None).is_none());
        // Density first, for the kinds that need mass.
        for kind in [StudyKind::Modal, StudyKind::DropTest, StudyKind::RandomPsd] {
            let study = thermal(&mut s, kind);
            assert_eq!(crate::material_gap(&study, None, Some(50.0)), Some(crate::MaterialGap::Density), "{kind:?}");
            assert_eq!(
                not_ready_hint(&study, Some(crate::MaterialGap::Density)),
                if kind == StudyKind::RandomPsd && study.constraints.is_empty() { "Add >=1 support" } else { "Needs a material density" }
            );
        }
        // An existing expansion stays; a missing one is filled.
        let with_alpha = WireMaterial { thermal_expansion_1_k: Some(1e-6), ..crate::solve_material(&s, &study) };
        assert_eq!(material_with_defaults(&with_alpha, 0).thermal_expansion_1_k, Some(1e-6));
        assert_eq!(material_with_defaults(&crate::solve_material(&s, &study), 1).thermal_expansion_1_k, Some(23.6e-6));
    }

    #[test]
    fn a_body_without_a_cad_material_is_flagged_before_the_solve_and_one_click_sets_steel() {
        let mut s = bar_study_session();
        let mut study = first_study(&s);
        study.use_cad_material = true;
        s.execute("sim.study.update", &json!({"id": study.id, "use_cad_material": true})).unwrap();
        let note = crate::fallback_material_note(&s, &first_study(&s)).expect("the bar has no CAD material");
        assert!(note.contains("`Bar`") && note.contains("fallback"), "{note}");
        // The study's own material (not following CAD) is a choice, not a fallback.
        let own = FeaStudy { use_cad_material: false, ..study.clone() };
        assert!(crate::fallback_material_note(&s, &own).is_none());
        s.execute("sim.study.update", &fallback_fix_params(&study)).unwrap();
        let after = first_study(&s);
        assert!(!after.use_cad_material && crate::fallback_material_note(&s, &after).is_none());
        let m = crate::solve_material(&s, &after);
        assert_eq!((m.name.as_str(), m.young_pa), ("Structural Steel", 200e9));
        assert!(m.density_kg_m3.is_some_and(|d| d > 0.0) && m.conductivity_w_m_k.is_some_and(|k| k > 0.0));
    }

    fn bar_session() -> Session {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s
    }

    fn named_bc(kind: usize, face: &str) -> WireConstraint {
        let mut c = bc_template(kind);
        let (name, faces) = constraint_parts_mut(&mut c);
        *name = format!("bc{kind}");
        *faces.0 = vec![face.to_owned()];
        c
    }

    fn named_load(kind: usize, face: &str) -> WireLoad {
        let mut l = load_template(kind);
        let (name, faces) = load_parts_mut(&mut l);
        *name = format!("load{kind}");
        if let Some(faces) = faces {
            *faces.0 = vec![face.to_owned()];
        }
        l
    }

    #[test]
    fn builder_templates_cover_every_kind_and_pass_engine_validation() {
        for k in 0..BC_KINDS.len() {
            assert_eq!(bc_kind_index(&bc_template(k)), k);
        }
        for k in 0..LOAD_KINDS.len() {
            assert_eq!(load_kind_index(&load_template(k)), k);
        }
        // Out-of-range kinds fall back to the first one rather than panicking.
        assert_eq!(bc_kind_index(&bc_template(99)), 0);
        assert_eq!(load_kind_index(&load_template(99)), 0);

        // Every template, once named and bound, is a study the engine accepts.
        let mut s = bar_session();
        let constraints: Vec<_> = (0..BC_KINDS.len()).map(|k| named_bc(k, "F1:-x")).collect();
        let loads: Vec<_> = (0..LOAD_KINDS.len()).map(|k| named_load(k, "F1:+x")).collect();
        let mesh = WireMeshSettings {
            layers_through_thickness: Some(DEFAULT_LAYERS),
            local_sizes: vec![WireLocalMeshSize {
                face_refs: Vec::new(),
                name: "Refine 1".into(),
                face_names: vec!["F1:+x".into()],
                target_size_m: 1e-3,
            }],
            ..WireMeshSettings::default()
        };
        let created = s
            .execute(
                "sim.study.create",
                &json!({"name": "All kinds", "body": "Bar", "use_cad_material": true, "mesh": mesh, "constraints": constraints, "loads": loads}),
            )
            .unwrap();
        assert_eq!(created["study"]["constraints"].as_array().map(Vec::len), Some(BC_KINDS.len()));
        assert_eq!(created["study"]["loads"].as_array().map(Vec::len), Some(LOAD_KINDS.len()));
    }

    #[test]
    fn rows_describe_values_in_display_units_and_names_stay_unique() {
        assert_eq!(describe_constraint(&named_bc(0, "F1:-x")), "Fixed `bc0`: F1:-x");
        assert_eq!(describe_constraint(&named_bc(3, "F1:-x")), "Pin RA `bc3`: F1:-x");
        assert_eq!(describe_constraint(&named_bc(4, "F1:-x")), "Disp [0, free, free] mm `bc4`: F1:-x");
        assert_eq!(describe_load(&named_load(1, "F1:+x")), "Pressure `load1` 1 MPa: F1:+x");
        assert_eq!(describe_load(&named_load(5, "F1:+x")), "Centrifugal `load5` 1000 rpm");
        assert!(describe_load(&named_load(2, "F1:+x")).starts_with("Remote `load2` F [0, 0, 0] N, M [0, 0, 10] N·m"));
        assert!((rad_s_to_rpm(rpm_to_rad_s(1234.5)) - 1234.5).abs() < 1e-9);
        assert_eq!(fmt_num(2.5e9), "2.50e9");
        assert_eq!(fmt_num(f64::NAN), "NaN");

        assert_eq!(next_name("Torque / Remote", &[]), "Torque 1");
        assert_eq!(next_name("Pin (Cyl)", &["Pin 1", "Pin 2"]), "Pin 3");
        assert_eq!(next_name("Fixed", &["Fixed 2"]), "Fixed 1");
    }

    /// Runs one headless frame of the card and returns its actions.
    fn frame(st: &mut State, session: &Session) -> Vec<(String, Value)> {
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            actions = show_card(st, session, ui, screen);
        });
        output.textures_delta.clear();
        actions
    }

    #[test]
    fn card_renders_every_kind_and_every_inline_editor_without_actions() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let constraints: Vec<_> = (0..BC_KINDS.len()).map(|k| named_bc(k, "F1:-x")).collect();
        let loads: Vec<_> = (0..LOAD_KINDS.len()).map(|k| named_load(k, "F1:+x")).collect();
        let mesh = WireMeshSettings {
            local_sizes: vec![WireLocalMeshSize {
                face_refs: Vec::new(),
                name: "Refine 1".into(),
                face_names: vec!["F1:+x".into()],
                target_size_m: 1e-3,
            }],
            ..WireMeshSettings::default()
        };
        s.execute("sim.study.create", &json!({"id": "all", "name": "All", "body": "Bar", "mesh": mesh, "constraints": constraints, "loads": loads}))
            .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(study.use_cad_material);

        let mut st = State { open: true, ..Default::default() };
        // Plain frame, then every builder kind, then every inline editor: drawing alone sends nothing.
        assert!(frame(&mut st, &s).is_empty());
        // The probe's safety factor follows the CAD material (Aluminum), not the stored fallback.
        assert_eq!(st.yield_pa, Some(276e6));
        for k in 0..BC_KINDS.len().max(LOAD_KINDS.len()) {
            st.draft_bc_kind = k.min(BC_KINDS.len() - 1);
            st.draft_load_kind = k.min(LOAD_KINDS.len() - 1);
            assert!(frame(&mut st, &s).is_empty());
            assert_eq!(bc_kind_index(&st.draft_bc), st.draft_bc_kind);
            assert_eq!(load_kind_index(&st.draft_load), st.draft_load_kind);
        }
        let edits = study
            .constraints
            .iter()
            .enumerate()
            .map(|(i, c)| (i, SetupEditItem::Constraint(c.clone())))
            .chain(study.loads.iter().enumerate().map(|(i, l)| (i, SetupEditItem::Load(l.clone()))))
            .chain(study.mesh.local_sizes.iter().enumerate().map(|(i, l)| (i, SetupEditItem::LocalSize(l.clone()))));
        for (index, item) in edits {
            st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "all", index, item));
            assert!(frame(&mut st, &s).is_empty());
            assert!(st.editing.is_some(), "an open editor stays open until Save or Cancel");
        }

        // An edit pointing past the list (the item was removed elsewhere) is dropped, not shown.
        st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "all", 99, SetupEditItem::Load(load_template(0))));
        assert!(frame(&mut st, &s).is_empty());
        assert!(st.editing.is_none());

        // The override path renders the presets instead of the CAD line.
        s.execute("sim.study.update", &json!({"id": "all", "use_cad_material": false})).unwrap();
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.yield_pa, Some(250e6));
    }

    #[test]
    fn multibody_panel_syncs_per_body_yields_for_probing_without_single_study_yield() {
        use fx_fea_types::{FIELD_VON_MISES_AVG, FieldLocation, NamedScalarField, SurfaceFrame};

        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"})).unwrap();
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "AlBar"})).unwrap();
        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let low_al = json!({"name": "WeakAl", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 50e6});
        let bodies = json!([
            {"key": {"definition": "SteelBar", "occurrence_path": []}, "label": "SteelBar", "use_cad_material": false, "material": steel},
            {"key": {"definition": "AlBar", "occurrence_path": []}, "label": "AlBar", "use_cad_material": false, "material": low_al}
        ]);
        s.execute("sim.study.create", &json!({"id": "joint", "name": "Joint", "bodies": bodies})).unwrap();

        let sf = WireSurfaceField {
            positions_m: vec![
                [0.0, 0.0, 0.0],
                [0.05, 0.0, 0.0],
                [0.0, 0.01, 0.0],
                [0.05, 0.01, 0.0],
                [0.05, 0.0, 0.0],
                [0.10, 0.0, 0.0],
                [0.05, 0.01, 0.0],
                [0.10, 0.01, 0.0],
            ],
            tri_indices: vec![[0, 1, 2], [1, 3, 2], [4, 5, 6], [5, 7, 6]],
            tri_face: vec![0, 0, 1, 1],
            face_names: vec!["SteelBar::F1:+z".into(), "AlBar::F2:+z".into()],
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3]; 8],
                max_displacement_m: 0.0,
                fields: vec![NamedScalarField {
                    name: FIELD_VON_MISES_AVG.into(),
                    unit: "Pa".into(),
                    location: FieldLocation::Node,
                    min_val: 100e6,
                    max_val: 100e6,
                    values: vec![100e6; 8],
                }],
                value: None,
                sample_index: None,
            }],
        };

        let mut st = crate::tests_support::armed_state(&s, "joint", "SteelBar");
        st.open = true;
        st.selected_study_id = Some("joint".into());
        if let Some(res) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            res.bodies = vec!["SteelBar".into(), "AlBar".into()];
            res.surface_field = Some(sf);
        }
        st.rebuild_overlay();
        st.probe = probe_vertex(&st, 4, None);

        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.yield_pa, None, "multi-body study must not populate a single study-level yield_pa");
        assert_eq!(st.body_yields.by_body, vec![("SteelBar".into(), 250.0), ("AlBar".into(), 50.0)]);
        assert_eq!(st.body_yields.fallback_mpa, None);
        let al_hit = st.probe.as_ref().unwrap();
        assert_eq!(al_hit.readout.body.as_deref(), Some("AlBar"));
        assert!((al_hit.readout.safety_factor.unwrap() - 0.5).abs() < 1e-4, "AlBar probe uses 50 MPa, not study steel");
        let steel_hit = probe_vertex(&st, 0, None).unwrap();
        assert_eq!(steel_hit.readout.body.as_deref(), Some("SteelBar"));
        assert!((steel_hit.readout.safety_factor.unwrap() - 2.5).abs() < 1e-4, "SteelBar probe uses 250 MPa");

        // Removing AlBar's yield strength refreshes the standing probe to withhold its safety factor.
        let no_yield_al = json!({"name": "BrittleAl", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0});
        let updated_bodies = json!([
            {"key": {"definition": "SteelBar", "occurrence_path": []}, "label": "SteelBar", "use_cad_material": false, "material": steel},
            {"key": {"definition": "AlBar", "occurrence_path": []}, "label": "AlBar", "use_cad_material": false, "material": no_yield_al}
        ]);
        s.execute("sim.study.update", &json!({"id": "joint", "bodies": updated_bodies})).unwrap();
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.probe.as_ref().unwrap().readout.safety_factor, None);
        assert!((probe_vertex(&st, 0, None).unwrap().readout.safety_factor.unwrap() - 2.5).abs() < 1e-4);
    }

    #[test]
    fn section_controls_and_path_plot_render_without_actions() {
        use crate::overlay::{SectionAxis, SectionCut};
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "cut", "name": "Cut", "body": "Bar"})).unwrap();
        let mut st = crate::tests_support::armed_state(&s, "cut", "Bar");
        assert!(frame(&mut st, &s).is_empty());
        let ov = st.cached_overlay.clone().unwrap();
        let x = SectionCut { axis: SectionAxis::X, fraction: 0.6, flip: false };
        assert_eq!(section_position_text(&ov, x).as_deref(), Some("X = 60.0 mm"));
        assert_eq!(section_position_text(&ov, SectionCut::default()), None);
        for axis in SectionAxis::ALL {
            for flip in [false, true] {
                st.set_section(SectionCut { axis: *axis, fraction: 0.6, flip });
                assert!(frame(&mut st, &s).is_empty());
                assert_eq!(st.section, SectionCut { axis: *axis, fraction: 0.6, flip }, "drawing keeps the plane");
            }
        }
        st.section.fraction = f32::NAN;
        assert!(frame(&mut st, &s).is_empty());

        // The path plot: picking A, then B, then the field changes; each frame sends nothing.
        st.set_path_mode(true);
        assert!(frame(&mut st, &s).is_empty());
        st.pick_path_point(0);
        assert!(frame(&mut st, &s).is_empty());
        st.pick_path_point(1);
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.path_samples.len(), 32);
        st.set_quantity(ResultQuantity::DisplacementMagMm);
        assert!(frame(&mut st, &s).is_empty());
        // Degenerate paths: one node twice, a path whose field is missing, a single sample.
        st.pick_path_point(2);
        st.pick_path_point(2);
        assert!(frame(&mut st, &s).is_empty());
        st.path_samples.truncate(1);
        assert!(frame(&mut st, &s).is_empty());
        st.path_samples.clear();
        assert!(frame(&mut st, &s).is_empty());
        // The path stays drawn with the picker off, in every results view.
        st.set_path_mode(false);
        assert!(frame(&mut st, &s).is_empty());
        for mut other in [
            crate::tests_support::armed_modal_state(&s, "cut", "Bar"),
            crate::tests_support::armed_harmonic_state(&s, "cut", "Bar"),
            crate::tests_support::armed_thermal_state(&s, "cut", "Bar", false),
        ] {
            other.set_section(x);
            other.set_path_mode(true);
            other.pick_path_point(0);
            other.pick_path_point(1);
            assert!(frame(&mut other, &s).is_empty());
        }
    }

    #[test]
    fn the_path_plot_spans_zero_to_its_length_and_summarises_the_values() {
        let sample = |dist_mm: f32, value: f32| PathSample { dist_mm, value, pos_mm: [0.0; 3], vertex: 0 };
        let rect = Rect::from_min_size(pos2(0.0, 0.0), PATH_PLOT_SIZE);
        let plot = rect.shrink(LOAD_CURVE_PAD);
        let samples = [sample(0.0, 10.0), sample(5.0, 30.0), sample(10.0, 20.0)];
        let pts = path_plot_points(&samples, rect);
        assert_eq!(pts.len(), 3);
        assert_eq!((pts[0].x, pts[2].x), (plot.left(), plot.right()), "A at the left, B at the right");
        assert_eq!((pts[0].y, pts[1].y), (plot.bottom(), plot.top()), "the smallest value at the bottom, the largest at the top");
        let sum = path_summary(&samples).unwrap();
        assert_eq!((sum.min, sum.mean, sum.max, sum.len_mm), (10.0, 20.0, 30.0, 10.0));

        // Degenerate: empty, one sample, a flat field, zero length and hostile values stay finite.
        assert!(path_plot_points(&[], rect).is_empty());
        assert!(path_summary(&[]).is_none());
        assert_eq!(path_plot_points(&[sample(0.0, 1.0)], rect).len(), 1);
        let flat = path_plot_points(&[sample(0.0, 4.0), sample(0.0, 4.0)], rect);
        assert!(flat.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
        let hostile = [sample(f32::NAN, 1.0), sample(1.0, f32::INFINITY), sample(2.0, 3.0)];
        assert_eq!(path_plot_points(&hostile, rect).len(), 1);
        assert_eq!(path_summary(&hostile).map(|s| (s.min, s.max)), Some((1.0, 3.0)));
    }

    #[test]
    fn modal_study_card_shows_setup_results_mode_table_and_animation_without_actions() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "modal", "name": MODAL_STUDY_NAME, "body": "Bar", "analysis": {"kind": "modal", "modes": 6, "min_hz": 10.0}}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(study.analysis.is_modal() && study.constraints.is_empty() && study.loads.is_empty());
        // Free-free with a CAD density: ready to solve.
        assert!(crate::study_readiness(&study, crate::solve_density(&s, &study)).is_ok());

        // Setup only, then with modal results on screen: drawing sends nothing.
        let mut st = State { open: true, selected_study_id: Some("modal".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        let mut st = crate::tests_support::armed_modal_state(&s, "modal", "Bar");
        assert!(frame(&mut st, &s).is_empty());
        st.set_active_mode(1);
        st.set_anim_playing(true);
        st.probe_mode = true;
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.active_frame(), crate::overlay::FrameSel::mode(1), "drawing keeps the chosen mode");

        // Without a density the modal study is not ready and says why.
        s.execute("sim.study.update", &json!({"id": "modal", "use_cad_material": false})).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        if crate::solve_density(&s, &study).is_none() {
            assert!(crate::study_readiness(&study, None).is_err());
        }
        assert!(frame(&mut st, &s).is_empty());

        // The new-study row with the Modal type chosen.
        let mut st = State { open: true, draft_kind: StudyKind::Modal, creating_study: true, ..Default::default() };
        assert_eq!(st.draft_study_name, STATIC_STUDY_NAME);
        assert!(frame(&mut st, &s).is_empty());
    }

    #[test]
    fn buckling_study_card_shows_setup_loads_results_table_and_animation_without_actions() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bk", "name": BUCKLING_STUDY_NAME, "body": "Bar", "analysis": {"kind": "buckle"}})).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert_eq!(study.analysis, WireAnalysisType::Buckle { modes: 4, shift: None });
        // A new buckling study waits for its supports and preload.
        assert!(crate::study_readiness(&study, crate::solve_density(&s, &study)).is_err());
        let mut st = State { open: true, selected_study_id: Some("bk".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty(), "setup only: drawing sends nothing");

        s.execute(
            "sim.study.update",
            &json!({"id": "bk", "analysis": {"kind": "buckle", "modes": 6, "shift": 1.5},
                "constraints": [{"kind": "fixed", "name": "Base", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Press", "face_names": ["F1:+x"], "force_n": [-1000.0, 0.0, 0.0]}]}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(crate::study_readiness(&study, None).is_ok(), "supports + a surface load: ready without a density");
        assert!(frame(&mut st, &s).is_empty());
        // The Mesh Study refuses a buckling study.
        assert_eq!(crate::converge_selected(&mut st, &s), Err(fx_engine_fea::CONVERGE_BUCKLE_REFUSAL.to_owned()));

        // Positive modes on screen: table, warning, animation; switching modes and playing send nothing.
        let mut st = crate::tests_support::armed_buckling_state(&s, "bk", "Bar", &[0.8, 3.0], vec![-2.0]);
        assert!(frame(&mut st, &s).is_empty());
        st.set_active_mode(1);
        st.set_anim_playing(true);
        st.probe_mode = true;
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.active_frame(), crate::overlay::FrameSel::mode(1), "drawing keeps the chosen mode");

        // With the stress against yield, and a load factor that yielding lowers.
        for (ratio, limited) in [(Some(6.44), Some(2.4)), (Some(0.4), None), (None, None)] {
            if let Some(b) = st.last_result.as_mut().map(std::sync::Arc::make_mut).and_then(|r| r.summary.buckling.as_mut()) {
                b.critical_stress_pa = Some(1.61e9);
                b.critical_stress_to_yield = ratio;
                b.load_factor_with_yielding = limited;
            }
            assert!(frame(&mut st, &s).is_empty());
        }

        // Tension only: no positive mode, no frames; the card still draws without panicking.
        let mut st = crate::tests_support::armed_buckling_state(&s, "bk", "Bar", &[], vec![-7.5, -20.0]);
        st.probe_mode = true;
        st.set_anim_playing(true);
        assert!(frame(&mut st, &s).is_empty());
        let mut st = crate::tests_support::armed_buckling_state(&s, "bk", "Bar", &[], Vec::new());
        if let Some(b) = st.last_result.as_mut().map(std::sync::Arc::make_mut).and_then(|r| r.summary.buckling.as_mut()) {
            b.conservative_warning.clear();
        }
        assert!(frame(&mut st, &s).is_empty());

        // The new-study row with the Buckling type chosen, and its default name following the type.
        let mut st = State { open: true, draft_kind: StudyKind::Buckling, creating_study: true, ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(default_study_name(StudyKind::Buckling), BUCKLING_STUDY_NAME);
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
    }

    /// Two instances of a one-box part (`Block` at the origin, its copy 40 mm along +y) and their
    /// live entries.
    fn two_instance_session() -> (Session, Vec<LiveBodyEntry>) {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("component.create", &json!({"name": "Part"})).unwrap();
        s.execute("solid.box", &json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Block"})).unwrap();
        s.execute("component.activate", &json!({"component": "root"})).unwrap();
        s.execute("occurrence.copy", &json!({"component": "Part", "translate": [0, 40, 0]})).unwrap();
        let live = fx_engine_fea::assembly::list_live_bodies(&s.doc, &s.model.state());
        assert_eq!(live.len(), 2);
        (s, live)
    }

    /// Three instances of a one-box part (`Block` and copies 40 and 80 mm along +y) and their live
    /// entries.
    fn three_instance_session() -> (Session, Vec<LiveBodyEntry>) {
        let (mut s, _) = two_instance_session();
        s.execute("occurrence.copy", &json!({"component": "Part", "translate": [0, 80, 0]})).unwrap();
        let live = fx_engine_fea::assembly::list_live_bodies(&s.doc, &s.model.state());
        assert_eq!(live.len(), 3);
        (s, live)
    }

    #[test]
    fn removing_a_body_keeps_each_heat_source_on_its_own_body() {
        let (mut s, live) = three_instance_session();
        s.execute("sim.study.create", &json!({"id": "heat", "name": "Heat", "body": live[0].world_name, "analysis": {"kind": "thermal"}})).unwrap();
        let mut study = first_study(&s);
        for entry in &live[1..] {
            let primary = if study.is_multibody() { None } else { fx_engine_fea::assembly::single_body_entry(&s.doc, &live, &study) };
            study = with_body_added(&study, primary, entry);
        }
        let (cmd, params) = bodies_update(&study);
        s.execute(&cmd, &params).unwrap();
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let heat = |name: &str, body: Option<u32>| WireLoad::HeatGeneration { name: name.into(), body, power_w_m3: 1e5 };
        let air = WireLoad::Convection {
            name: "Air A".into(),
            face_names: vec!["F3:+z".into()],
            face_refs: vec![r(0, "F3:+z")],
            film_w_m2_k: 10.0,
            ambient_temp_c: 20.0,
        };
        let cold = WireConstraint::Temperature {
            name: "Cold B".into(),
            face_names: vec!["F3:-z".into()],
            face_refs: vec![r(1, "F3:-z")],
            temperature_c: 20.0,
        };
        let loads = vec![heat("Coil B", Some(1)), heat("Everywhere", None), heat("Coil C", Some(2)), air];
        s.execute("sim.study.update", &json!({"id": "heat", "loads": loads, "constraints": [cold]})).unwrap();
        let study = first_study(&s);
        let labels: Vec<String> = (0..3).map(|i| study_body_label(&study, i)).collect();
        // Each heat source's body label, `*` for every body.
        let heated = |st: &FeaStudy| -> Vec<(String, String)> {
            st.loads
                .iter()
                .filter_map(|l| match l {
                    WireLoad::HeatGeneration { name, body, .. } => {
                        Some((name.clone(), body.map_or_else(|| "*".to_owned(), |b| study_body_label(st, b as usize))))
                    }
                    _ => None,
                })
                .collect()
        };
        let on = |name: &str, body: &str| (name.to_owned(), body.to_owned());

        // Before the heated body: B's and C's heat follow them down one index; heat everywhere stays.
        let before = without_body(&study, 0);
        assert_eq!(heated(&before.study), vec![on("Coil B", &labels[1]), on("Everywhere", "*"), on("Coil C", &labels[2])]);
        assert_eq!(before.dropped, vec!["load `Air A`".to_owned()]);
        // At the heated body: its heater and its temperature go with it, never to C, and the note says so.
        let at = without_body(&study, 1);
        assert_eq!(heated(&at.study), vec![on("Everywhere", "*"), on("Coil C", &labels[2])]);
        assert_eq!(at.dropped, vec!["temperature `Cold B`".to_owned(), "heat generation `Coil B`".to_owned()]);
        assert_eq!(
            at.notice(&labels[1]).as_deref(),
            Some(format!("Removing `{}` also removed what was only on it: temperature `Cold B`, heat generation `Coil B`.", labels[1]).as_str())
        );
        // After the heated body: B keeps its heater and index; only C's goes.
        let after = without_body(&study, 2);
        assert_eq!(heated(&after.study), vec![on("Coil B", &labels[1]), on("Everywhere", "*")]);
        assert_eq!(after.dropped, vec!["heat generation `Coil C`".to_owned()]);
        assert_eq!(without_body(&study, 9).notice("x"), None, "nothing removed, nothing to say");

        // Every removal is a study the engine accepts, and it stores the heat where the panel put it.
        for removal in [before, at, after] {
            let (cmd, params) = bodies_update(&removal.study);
            s.execute(&cmd, &params).unwrap();
            assert_eq!(heated(&first_study(&s)), heated(&removal.study));
            s.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(first_study(&s), study);
        }

        // Airflow openings are named on body 0: they go with body 0 and stay with any other.
        let mut cfd = study.clone();
        cfd.analysis = StudyKind::Cfd.default_analysis();
        if let WireAnalysisType::CfdFlow { mode, inlet_faces, outlet_faces, .. } = &mut cfd.analysis {
            *mode = WireFlowMode::Internal;
            *inlet_faces = vec!["F3:-x".into()];
            *outlet_faces = vec!["F3:+x".into()];
        }
        let ports = |st: &FeaStudy| match &st.analysis {
            WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } => (inlet_faces.len(), outlet_faces.len()),
            _ => (9, 9),
        };
        let first_gone = without_body(&cfd, 0);
        assert_eq!(ports(&first_gone.study), (0, 0));
        assert_eq!(first_gone.dropped, vec!["load `Air A`".to_owned(), "the airflow inlet faces".to_owned(), "the airflow outlet faces".to_owned()]);
        assert_eq!(ports(&without_body(&cfd, 1).study), (1, 1));
    }

    #[test]
    fn single_body_material_follows_the_bound_copy_not_its_old_name() {
        let (mut s, live) = two_instance_session();
        s.execute("material.assign", &json!({"bodies": [live[0].world_name], "material": "Aluminum"})).unwrap();
        // Every placement of the part's body shares its material, as the solve reads it.
        // Bound to the copy, which then takes over the name `Block` when the first is deleted.
        s.execute("sim.study.create", &json!({"id": "copy", "name": "Copy", "body": live[1].world_name})).unwrap();
        let study = first_study(&s);
        assert!(study.use_cad_material);
        let aluminium = crate::solve_material(&s, &study);
        assert_eq!(crate::fallback_material_note(&s, &study), None);
        let first = live[0].key.occurrence_path.last().copied().unwrap();
        s.execute("selection.delete", &json!({"occurrences": [first]})).unwrap();
        let study = first_study(&s);
        assert_ne!(crate::single_body_world(&s, &study).as_deref(), Some(study.body.as_str()), "the copy was renamed");
        // The preview and the fallback note read the bound copy's CAD material, as the solve does.
        assert_eq!(crate::solve_material(&s, &study), aluminium);
        assert_eq!(crate::single_body_cad_material(&s, &study).map(|m| m.name), Some(aluminium.name.clone()));
        assert_eq!(crate::fallback_material_note(&s, &study), None, "no false fallback warning");
    }

    #[test]
    fn airflow_ports_picked_on_two_copies_keep_their_own_body() {
        let (mut s, live) = two_instance_session();
        // A quarter turn: the copy's local face names match the original's, its faces do not.
        let copy = live[1].key.occurrence_path.last().copied().unwrap();
        s.execute("occurrence.move", &json!({"occurrence": copy, "translate": [0, 0, 0], "axis": [0, 0, 1], "angle": "90 deg"})).unwrap();
        let live = fx_engine_fea::assembly::list_live_bodies(&s.doc, &s.model.state());
        let duct = json!({"kind": "cfd_flow", "mode": "internal"});
        s.execute("sim.study.create", &json!({"id": "duct", "name": "Duct", "body": live[0].world_name, "analysis": duct})).unwrap();
        let single = first_study(&s);
        let primary = fx_engine_fea::assembly::single_body_entry(&s.doc, &live, &single);
        let (cmd, params) = bodies_update(&with_body_added(&single, primary, &live[1]));
        s.execute(&cmd, &params).unwrap();
        let study = first_study(&s);

        // Pick the same local face on each copy: the inlet on the first, the outlet on the copy.
        let picked = |i: usize| {
            vec![PickedFace { body: live[i].world_name.clone(), face_name: "F3:-x".into(), inferred: false, body_key: Some(live[i].key.clone()) }]
        };
        let mut edit = CfdEdit::of(&study.analysis).unwrap();
        set_cfd_port(&mut edit, true, &study_picks(&study, &study.body, &picked(0)));
        set_cfd_port(&mut edit, false, &study_picks(&study, &study.body, &picked(1)));
        s.execute("sim.study.update", &json!({"id": "duct", "analysis": fit_cfd(edit)})).unwrap();
        let stored = first_study(&s);
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let refs = |st: &FeaStudy| match &st.analysis {
            WireAnalysisType::CfdFlow { inlet_face_refs, outlet_face_refs, .. } => (inlet_face_refs.clone(), outlet_face_refs.clone()),
            _ => (Vec::new(), Vec::new()),
        };
        assert_eq!(refs(&stored), (vec![r(0, "F3:-x")], vec![r(1, "F3:-x")]), "each opening on its own copy");
        // The panel shows each opening with its body.
        let picks = study_picks(&stored, &stored.body, &[]);
        let mut drafts = DragDrafts::new();
        let (_, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &stored, &picks, ui, actions));
        let outlet = format!("{} :: F3:-x", live[1].world_name);
        assert!(texts.contains(&outlet), "`{outlet}` shows: {texts:?}");

        // Removing the copy takes the outlet only; removing the first body moves the outlet down.
        let copy_gone = without_body(&stored, 1);
        assert_eq!(refs(&copy_gone.study), (vec![r(0, "F3:-x")], Vec::new()));
        assert_eq!(copy_gone.dropped, vec!["the airflow outlet faces".to_owned()]);
        let first_gone = without_body(&stored, 0);
        assert_eq!(refs(&first_gone.study), (Vec::new(), vec![r(0, "F3:-x")]));
        assert_eq!(first_gone.dropped, vec!["the airflow inlet faces".to_owned()]);
        for removal in [copy_gone, first_gone] {
            let (cmd, params) = bodies_update(&removal.study);
            s.execute(&cmd, &params).unwrap();
            assert_eq!(refs(&first_study(&s)), refs(&removal.study), "the engine stores what the panel sent");
            s.execute("edit.undo", &json!({})).unwrap();
        }
    }

    #[test]
    fn setup_drafts_never_cross_designs_or_outlive_an_undo_of_their_row() {
        let ctx = egui::Context::default();
        let s = bar_study_session();
        let study = first_study(&s);
        let row = SetupEditItem::Load(study.loads[0].clone());
        let edited = |owner: DraftOwner| {
            let mut draft = SetupEdit::new(owner, "tpl", 0, row.clone());
            if let SetupEditItem::Load(l) = &mut draft.item {
                *load_parts_mut(l).0 = "Edited".into();
            }
            draft
        };
        let save = |texts: &[(String, Rect)]| texts.iter().find(|(t, _)| t == "Save").map(|(_, r)| *r);

        // A draft in its own design saves over its row.
        let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
        st.editing = Some(edited(DraftOwner::of(&s)));
        let actions = click_card(&ctx, &mut st, &s, save);
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].1["loads"][0]["name"], json!("Edited"));
        assert!(st.editing.is_none() && st.setup_notice.is_none());

        // Another design tab with the same study id and the same row: the draft never reaches it.
        let other = bar_study_session();
        assert_eq!(first_study(&other).loads, study.loads);
        st.editing = Some(edited(DraftOwner::of(&s)));
        assert!(frame(&mut st, &other).is_empty());
        assert!(st.editing.is_none());
        let note = st.setup_notice.clone().map(|n| n.text).unwrap_or_default();
        assert!(note.contains("another design"), "{note}");
        // The tab switch itself drops the draft and the note.
        let mut host = State { selected_study_id: Some("tpl".into()), ..Default::default() };
        crate::tick(&mut host, &s, &ctx);
        host.editing = Some(edited(DraftOwner::of(&s)));
        host.setup_notice = Some(SetupNotice { study_id: "tpl".into(), text: "old".into() });
        crate::tick(&mut host, &other, &ctx);
        assert!(host.editing.is_none() && host.setup_notice.is_none());

        // An unrelated edit keeps the draft open and moves it to the new revision.
        let mut s = bar_study_session();
        let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
        let mut force = study.loads[0].clone();
        if let WireLoad::ForceOnFaces { force_n, .. } = &mut force {
            force_n[0] = 42.0;
        }
        s.execute("sim.study.update", &json!({"id": "tpl", "loads": [force.clone()]})).unwrap();
        let row = SetupEditItem::Load(force);
        st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "tpl", 0, row.clone()));
        s.execute("sim.study.update", &json!({"id": "tpl", "mesh": {"target_size_m": 0.004}})).unwrap();
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.editing.as_ref().map(|e| e.owner), Some(DraftOwner::of(&s)));

        // An undo that changes the row under the draft: the draft is discarded with a note, and a
        // Save of it is refused.
        s.execute("edit.undo", &json!({})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        let undone = first_study(&s);
        assert_eq!(undone.loads, study.loads, "the force edit is undone");
        let stale = st.editing.clone();
        assert!(frame(&mut st, &s).is_empty());
        assert!(st.editing.is_none());
        let note = st.setup_notice.clone().map(|n| n.text).unwrap_or_default();
        assert!(note.starts_with("Your edit was discarded") && note.contains("undo"), "{note}");
        st.editing = stale;
        assert!(!draft_still_fits(&mut st, DraftOwner::of(&s), &undone));
        let note = st.setup_notice.clone().map(|n| n.text).unwrap_or_default();
        assert!(note.starts_with("Not saved"), "{note}");
        // A draft of a row that is gone is refused too.
        st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "tpl", 5, row));
        assert!(!draft_still_fits(&mut st, DraftOwner::of(&s), &undone));
        // The note shows on the card and its `×` dismisses it.
        st.setup_notice = Some(SetupNotice { study_id: "tpl".into(), text: "A note".into() });
        st.editing = None;
        let actions = click_card(&ctx, &mut st, &s, |texts| text_near(texts, "×", "A note"));
        assert!(actions.is_empty(), "{actions:?}");
        assert!(st.setup_notice.is_none());
    }

    #[test]
    fn a_material_preset_keeps_a_template_study_solvable() {
        let mut s = bar_study_session();
        let study = first_study(&s);
        s.execute("sim.study.update", &template_update(&s, &study, StudyTemplate::HeatsinkCht).params).unwrap();
        let cht = first_study(&s);
        assert!(crate::heats_cfd_solid(&cht) && crate::needs_specific_heat(&cht) && crate::reads_density(&cht));
        assert_eq!(crate::session_readiness(&s, &cht), Ok(()));
        // Every preset is complete: picking one keeps the heated airflow study solvable.
        for (idx, preset) in MATERIAL_PRESETS.iter().enumerate() {
            s.execute("sim.study.update", &json!({"id": "tpl", "material": preset_material(idx)})).unwrap();
            let after = first_study(&s);
            assert_eq!(after.material.name, preset.label);
            assert_eq!(crate::session_readiness(&s, &after), Ok(()), "{}", preset.label);
            assert_eq!(crate::material_gap_of(&after, &crate::solve_material(&s, &after)), None, "{}", preset.label);
        }
        // A material without specific heat is caught before the worker, named, and its field shows.
        let bare = WireMaterial { specific_heat_j_kg_k: None, ..preset_material(1) };
        s.execute("sim.study.update", &json!({"id": "tpl", "material": bare})).unwrap();
        let after = first_study(&s);
        let err = crate::session_readiness(&s, &after).unwrap_err();
        assert!(err.contains("specific heat") && err.contains("Bar"), "{err}");
        assert_eq!(crate::material_gap_of(&after, &bare), Some(crate::MaterialGap::SpecificHeat));
        assert_eq!(not_ready_hint(&after, Some(crate::MaterialGap::SpecificHeat)), "Needs a specific heat");
        let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
        let ctx = egui::Context::default();
        let _ = card_frame_on(&ctx, &mut st, &s, Vec::new());
        let (_, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
        assert!(has_text(&texts, "c_p:") && has_text(&texts, "ρ:"), "{texts:?}");
        assert!(has_text(&texts, material_gap_prompt(crate::MaterialGap::SpecificHeat)), "{texts:?}");
        // The one-click fix fills it.
        let fixed = material_with_defaults(&bare, 1);
        assert_eq!(crate::material_gap_of(&after, &fixed), None);

        // Thermal stress needs the expansion; an unheated airflow study needs no specific heat.
        let mut stress = after.clone();
        stress.analysis = WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        let no_alpha = WireMaterial { thermal_expansion_1_k: None, ..preset_material(0) };
        assert_eq!(crate::material_gap_of(&stress, &no_alpha), Some(crate::MaterialGap::Expansion));
        assert_eq!(crate::material_gap_of(&stress, &preset_material(0)), None);
        let mut unheated = after.clone();
        if let WireAnalysisType::CfdFlow { solid_heat_power_w, .. } = &mut unheated.analysis {
            *solid_heat_power_w = 0.0;
        }
        assert!(!crate::needs_specific_heat(&unheated) && crate::material_gap_of(&unheated, &bare).is_none());
        // Each body of an assembly is checked, by name.
        let mixed = [("Left".to_owned(), preset_material(1)), ("Right".to_owned(), bare.clone())];
        let err = crate::materials_readiness(&after, &mixed).unwrap_err();
        assert!(err.contains("`Right`") && err.contains("specific heat"), "{err}");
        assert_eq!(crate::materials_readiness(&after, &mixed[..1]), Ok(()));
    }

    #[test]
    fn multibody_card_renders_bodies_ties_suggestions_and_body_results_without_actions() {
        let (mut s, live) = two_instance_session();
        let (a, b) = (&live[0], &live[1]);
        // A single-body study on two live bodies already shows the Bodies section; drawing sends nothing.
        s.execute("sim.study.create", &json!({"id": "one", "name": "One", "body": a.world_name})).unwrap();
        let mut st = State { open: true, selected_study_id: Some("one".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());

        // Including the second body seeds the study's own body first, keyed by instance.
        let single = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let primary = fx_engine_fea::assembly::single_body_entry(&s.doc, &live, &single);
        assert_eq!(primary.map(|p| &p.key), Some(&a.key), "the study is bound to the placement it was created on");
        // Its face picks are taken on that placement (by its current name), never on the other copy.
        let bound = fx_engine_fea::assembly::single_body_world_name(&s.doc, &s.model.state(), &single).unwrap();
        assert_eq!(bound, a.world_name);
        let on = |body: &str, face: &str| PickedFace { body: body.into(), face_name: face.into(), inferred: false, body_key: None };
        let picks = study_picks(&single, &bound, &[on(&a.world_name, "F3:+z"), on(&b.world_name, "F3:-z")]);
        assert_eq!((picks.names, picks.refs.len()), (vec!["F3:+z".to_owned()], 0));
        let both = with_body_added(&single, primary, b);
        assert_eq!(both.bodies.iter().map(|x| x.key.clone()).collect::<Vec<_>>(), vec![a.key.clone(), b.key.clone()]);
        let (cmd, params) = bodies_update(&both);
        s.execute(&cmd, &params).unwrap();

        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let tie = WireTie { name: "Tie 1".into(), main: vec![r(0, "F3:+y")], secondary: vec![r(1, "F3:-y")], position_tolerance_m: None };
        let fixed = WireConstraint::Fixed { name: "Base".into(), face_names: vec!["F3:-z".into()], face_refs: vec![r(0, "F3:-z")] };
        let push = WireLoad::ForceOnFaces {
            name: "Push".into(),
            face_names: vec!["F3:+y".into()],
            face_refs: vec![r(1, "F3:+y")],
            force_n: [0.0, 100.0, 0.0],
        };
        s.execute("sim.study.update", &json!({"id": "one", "ties": [tie], "constraints": [fixed], "loads": [push]})).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(study.is_multibody());
        assert_eq!(study.ties.len(), 1);
        assert!(frame(&mut st, &s).is_empty());
        assert!(st.hovered_tie_idx.is_none());

        // Candidates (one already confirmed, one new) and a suggestion error render without acting.
        st.tie_suggestions_study = Some("one".into());
        st.tie_suggestions = vec![
            WireTieSuggestion {
                main: r(1, "F3:-y"),
                secondary: r(0, "F3:+y"),
                main_body_id: "1".into(),
                secondary_body_id: "0".into(),
                gap_m: 0.0,
                overlap_area_m2: 1e-4,
                exact: true,
            },
            WireTieSuggestion {
                main: r(0, "F3:+x"),
                secondary: r(1, "F3:+x"),
                main_body_id: "0".into(),
                secondary_body_id: "1".into(),
                gap_m: 5e-5,
                overlap_area_m2: 1e-5,
                exact: false,
            },
        ];
        assert!(suggestion_confirmed(&study, &st.tie_suggestions[0]), "a swapped pair is the same tie");
        assert!(!suggestion_confirmed(&study, &st.tie_suggestions[1]));
        assert!(frame(&mut st, &s).is_empty());
        st.tie_suggest_error = Some("fea-worker has no suggest-ties".into());
        assert!(frame(&mut st, &s).is_empty());
        let confirmed = tie_from_suggestion(&study, &st.tie_suggestions[1]);
        assert_eq!(confirmed.name, "Tie 2");
        assert_eq!((confirmed.main, confirmed.secondary), (vec![r(0, "F3:+x")], vec![r(1, "F3:+x")]));

        // Picks on both instances bind by key; a manual tie splits them by body.
        let picked = vec![
            PickedFace { body: a.world_name.clone(), face_name: "F3:+y".into(), inferred: false, body_key: Some(a.key.clone()) },
            PickedFace { body: b.world_name.clone(), face_name: "F3:-y".into(), inferred: false, body_key: Some(b.key.clone()) },
            PickedFace { body: "Elsewhere".into(), face_name: "F1:+x".into(), inferred: false, body_key: None },
        ];
        let picks = study_picks(&study, &study.body, &picked);
        assert_eq!(picks.refs, vec![r(0, "F3:+y"), r(1, "F3:-y")]);
        assert_eq!(ref_label(&picks.labels, &picks.refs[1]), format!("{} :: F3:-y", b.world_name));
        let manual = tie_from_picks(&study, &picks).unwrap();
        assert_eq!((manual.main, manual.secondary), (vec![r(0, "F3:+y")], vec![r(1, "F3:-y")]));
        assert!(tie_from_picks(&study, &Picks { refs: vec![r(0, "F3:+y")], ..picks.clone() }).is_none(), "one body is no tie");
        st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "one", 0, SetupEditItem::Constraint(study.constraints[0].clone())));
        assert!(frame(&mut st, &s).is_empty());
        st.editing = None;

        // Per-body results table.
        let mut armed = crate::tests_support::armed_state(&s, "one", &a.world_name);
        armed.tie_suggestions_study = None;
        if let Some(res) = armed.last_result.as_mut().map(std::sync::Arc::make_mut) {
            res.bodies = live.iter().map(|e| e.world_name.clone()).collect();
            res.summary.body_summaries = live
                .iter()
                .map(|e| fx_fea_types::WireBodySummary {
                    id: e.world_name.clone(),
                    node_count: 10,
                    element_count: 4,
                    max_displacement_m: 1e-5,
                    max_von_mises_pa: 2e6,
                    min_safety_factor: Some(125.0),
                    min_temperature_c: None,
                    max_temperature_c: None,
                })
                .collect();
        }
        armed.rebuild_overlay();
        assert!(frame(&mut armed, &s).is_empty());

        // Dropping body 0 drops what was bound only there and renumbers the rest.
        let fewer = without_body(&study, 0).study;
        assert_eq!(fewer.bodies.len(), 1);
        assert_eq!(fewer.bodies[0].key, b.key);
        assert!(fewer.constraints.is_empty() && fewer.ties.is_empty());
        assert_eq!(fewer.loads[0].resolved_face_refs(), vec![r(0, "F3:+y")]);
        assert_eq!(fewer.body, b.world_name);
        // Out-of-range removal changes nothing.
        assert_eq!(without_body(&study, 9), BodyRemoval { study: study.clone(), dropped: Vec::new() });
    }

    #[test]
    fn load_factor_colours_follow_the_margin() {
        let t = Tokens::get();
        assert_eq!(load_factor_color(0.5), t.error);
        assert_eq!(load_factor_color(1.0), t.error);
        assert_eq!(load_factor_color(f64::NAN), t.error);
        assert_eq!(load_factor_color(1.5), t.warning);
        assert_eq!(load_factor_color(2.0), t.form_success);
        assert_eq!(load_factor_color(40.0), t.form_success);
    }

    fn named_thermal(kind: usize, face: &str) -> ThermalItem {
        match thermal_template(kind) {
            ThermalItem::Constraint(mut c) => {
                let (name, faces) = constraint_parts_mut(&mut c);
                *name = format!("th{kind}");
                *faces.0 = vec![face.to_owned()];
                ThermalItem::Constraint(c)
            }
            ThermalItem::Load(mut l) => {
                let (name, faces) = load_parts_mut(&mut l);
                *name = format!("th{kind}");
                if let Some(faces) = faces {
                    *faces.0 = vec![face.to_owned()];
                }
                ThermalItem::Load(l)
            }
        }
    }

    /// A thermal (or thermal stress) study `id` on the bar with every thermal kind, plus a fixed
    /// support.
    fn thermal_session(id: &str, analysis: Value) -> Session {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let mut constraints = vec![serde_json::to_value(named_bc(0, "F1:-x")).unwrap()];
        let mut loads = Vec::new();
        for k in 0..THERMAL_KINDS.len() {
            match named_thermal(k, "F1:+x") {
                ThermalItem::Constraint(c) => constraints.push(serde_json::to_value(c).unwrap()),
                ThermalItem::Load(l) => loads.push(serde_json::to_value(l).unwrap()),
            }
        }
        s.execute(
            "sim.study.create",
            &json!({"id": id, "name": "Heat", "body": "Bar", "analysis": analysis, "constraints": constraints, "loads": loads}),
        )
        .unwrap();
        s
    }

    #[test]
    fn thermal_templates_describe_in_display_units_and_pass_engine_validation() {
        assert_eq!(describe_constraint(&named_bc(0, "F1:-x")), "Fixed `bc0`: F1:-x");
        let rows: Vec<String> = (0..THERMAL_KINDS.len())
            .map(|k| match named_thermal(k, "F1:+x") {
                ThermalItem::Constraint(c) => describe_constraint(&c),
                ThermalItem::Load(l) => describe_load(&l),
            })
            .collect();
        assert_eq!(
            rows,
            [
                "Temp 100 °C `th0`: F1:+x",
                "Heat flux `th1` 10.0 kW/m²: F1:+x",
                "Convection `th2` h 25 W/(m²·K) at 20 °C: F1:+x",
                "Heat gen `th3` 1000 kW/m³",
            ]
        );
        let gen1 = WireLoad::HeatGeneration { name: "G".into(), body: Some(1), power_w_m3: 5e5 };
        assert_eq!(describe_load_in(&gen1, &["Plate".into(), "Coil".into()]), "Heat gen `G` 500 kW/m³ in Coil");
        assert_eq!(describe_load(&gen1), "Heat gen `G` 500 kW/m³ in body #1");
        // Thermal items are not offered by the mechanical builders.
        assert_eq!(
            bc_kind_index(&WireConstraint::Temperature { name: String::new(), face_names: Vec::new(), face_refs: Vec::new(), temperature_c: 0.0 }),
            usize::MAX
        );
        assert_eq!(load_kind_index(&gen1), usize::MAX);
        // Out-of-range kinds fall back to a temperature.
        assert!(matches!(thermal_template(99), ThermalItem::Constraint(WireConstraint::Temperature { .. })));

        // Every template, named and bound, is a study the engine accepts, for both thermal kinds.
        for analysis in [json!({"kind": "thermal"}), json!({"kind": "thermal_stress", "reference_temp_c": 25.0})] {
            let s = thermal_session("heat", analysis);
            let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
            assert_eq!((study.constraints.len(), study.loads.len()), (2, 3));
            assert!(crate::study_readiness(&study, None).is_ok());
        }
    }

    #[test]
    fn add_thermal_item_binds_picks_and_names_uniquely() {
        let s = thermal_session("heat", json!({"kind": "thermal"}));
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let picks = Picks { names: vec!["F1:+y".into()], ..Picks::default() };

        let (cmd, params) = add_thermal_item(&study, &picks, thermal_template(0), "Temperature").unwrap();
        assert_eq!(cmd, "sim.study.update");
        let added = params["constraints"].as_array().and_then(|a| a.last()).cloned().unwrap();
        assert_eq!(added["kind"], "temperature");
        assert_eq!(added["name"], "Temperature 1");
        assert_eq!(added["face_names"], json!(["F1:+y"]));

        let (_, params) = add_thermal_item(&study, &picks, thermal_template(2), "Convection").unwrap();
        let added = params["loads"].as_array().and_then(|a| a.last()).cloned().unwrap();
        assert_eq!(
            (added["kind"].as_str(), added["film_w_m2_k"].as_f64(), added["ambient_temp_c"].as_f64()),
            (Some("convection"), Some(25.0), Some(20.0))
        );

        // Heat generation takes no faces, so it adds with nothing picked; face items do not.
        let none = Picks::default();
        assert!(add_thermal_item(&study, &none, thermal_template(1), "Heat Flux").is_none());
        let (_, params) = add_thermal_item(&study, &none, thermal_template(3), "Heat Gen").unwrap();
        let added = params["loads"].as_array().and_then(|a| a.last()).cloned().unwrap();
        assert_eq!(added["kind"], "heat_generation");
        assert!(added.get("body").is_none(), "every body unless one is chosen");
        assert_eq!(params["loads"].as_array().map(Vec::len), Some(study.loads.len() + 1));
    }

    #[test]
    fn thermal_result_lines_format_temperatures_flux_and_heat() {
        let th = WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 42.0,
            max_heat_flux_w_m2: 4e4,
            total_heat_in_w: 12.5,
            total_heat_out_w: 12.4,
            heat_balance_error_rel: 0.008,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(0.1),
            heat_flow_negligible: false,
            boundary_heat_flows: Vec::new(),
        };
        assert_eq!(thermal_result_lines(&th), ["Temperature: 20.0 °C … 42.0 °C", "Max Heat Flux: 40.0 kW/m²", "Heat In / Out: 12.5 W / 12.4 W"]);
        let bad = WireThermalSummary { total_heat_in_w: f64::NAN, max_heat_flux_w_m2: f64::INFINITY, ..th.clone() };
        assert_eq!(thermal_result_lines(&bad)[1..], ["Max Heat Flux: —".to_owned(), "Heat In / Out: — / 12.4 W".to_owned()]);
        assert!(reference_result_lines(&th, &[]).is_empty(), "a plain thermal result has no stress-free temperature");
    }

    #[test]
    fn conflicting_stress_free_temperatures_show_per_body_with_the_study_value_as_fallback() {
        // One body's material sets 25 °C, the other follows the study's 20 °C.
        let th = WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 42.0,
            max_heat_flux_w_m2: 4e4,
            total_heat_in_w: 12.5,
            total_heat_out_w: 12.4,
            heat_balance_error_rel: 0.008,
            reference_temp_c: Some(20.0),
            body_reference_temps_c: vec![25.0, 20.0],
            heat_balance_abs_w: Some(0.1),
            heat_flow_negligible: false,
            boundary_heat_flows: Vec::new(),
        };
        let labels = ["Block".to_owned(), "Block (Part:2)".to_owned()];
        assert_eq!(
            reference_result_lines(&th, &labels),
            ["Stress-free (Block): 25.0 °C", "Stress-free (Block (Part:2)): 20.0 °C", "Study T_ref (fallback): 20.0 °C"]
        );
        let older = WireThermalSummary { body_reference_temps_c: Vec::new(), ..th.clone() };
        assert_eq!(reference_result_lines(&older, &labels), ["Stress-free: not reported per body", "Study T_ref (fallback): 20.0 °C"]);
        let one = WireThermalSummary { body_reference_temps_c: vec![25.0], ..th };
        assert_eq!(reference_result_lines(&one, &labels[..1])[0], "Stress-free: 25.0 °C");

        // The settings predict the same from the materials, and say nothing when all follow T_ref.
        let warm = WireMaterial { reference_temp_c: Some(25.0), ..preset_material(0) };
        let plain = WireMaterial { reference_temp_c: None, ..preset_material(0) };
        let materials = vec![(labels[0].clone(), warm), (labels[1].clone(), plain.clone())];
        assert_eq!(
            reference_setting_lines(20.0, &materials),
            ["Stress-free (Block): 25.0 °C (body material)", "Stress-free (Block (Part:2)): 20.0 °C (study fallback)"]
        );
        assert!(reference_setting_lines(20.0, &[(labels[1].clone(), plain)]).is_empty());
    }

    #[test]
    fn thermal_study_cards_render_setup_editors_and_results_without_actions() {
        for (analysis, stress) in [(json!({"kind": "thermal"}), false), (json!({"kind": "thermal_stress"}), true)] {
            let mut s = thermal_session("heat", analysis);
            let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
            assert_eq!(study.analysis.is_thermal_stress(), stress);

            // Setup only, then every inline thermal editor open: drawing sends nothing.
            let mut st = State { open: true, selected_study_id: Some("heat".into()), ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
            let edits = study
                .constraints
                .iter()
                .enumerate()
                .map(|(i, c)| (i, SetupEditItem::Constraint(c.clone())))
                .chain(study.loads.iter().enumerate().map(|(i, l)| (i, SetupEditItem::Load(l.clone()))));
            for (index, item) in edits {
                st.editing = Some(SetupEdit::new(DraftOwner::of(&s), "heat", index, item));
                assert!(frame(&mut st, &s).is_empty());
                assert!(st.editing.is_some());
            }
            st.editing = None;

            // With results on screen (and the probe placed): drawing sends nothing.
            let mut st = crate::tests_support::armed_thermal_state(&s, "heat", "Bar", stress);
            st.probe_mode = true;
            st.probe = crate::pins::probe_vertex(&st, 1, None);
            assert!(st.probe.is_some());
            assert!(frame(&mut st, &s).is_empty());
            let want = if stress { ResultQuantity::VonMisesAvgMpa } else { ResultQuantity::TemperatureC };
            assert_eq!(st.quantity, want, "drawing keeps the default field");

            // The override material shows its editable thermal properties.
            s.execute("sim.study.update", &json!({"id": "heat", "use_cad_material": false})).unwrap();
            assert!(frame(&mut st, &s).is_empty());
        }

        // The new-study row with the thermal types chosen.
        let s = bar_session();
        for kind in [StudyKind::Thermal, StudyKind::ThermalStress] {
            let mut st = State { open: true, draft_kind: kind, creating_study: true, ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
        }
        assert_eq!(default_study_name(StudyKind::ThermalStress), THERMAL_STRESS_STUDY_NAME);
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
    }

    // ----- Phase 4A: nonlinear static -----

    #[test]
    fn nonlinear_study_card_renders_settings_plasticity_contacts_and_results_without_actions() {
        let (mut s, live) = two_instance_session();
        let (a, b) = (&live[0], &live[1]);
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let bodies = json!([{"key": a.key, "label": "Block"}, {"key": b.key, "label": "Block (Part:2)"}]);
        let contact =
            WireContact { name: "Contact 1".into(), main: vec![r(0, "F3:+y")], secondary: vec![r(1, "F3:-y")], friction: 0.1, penalty_scale: None };
        let material = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "yield_pa": 250e6, "hardening_modulus_pa": 2e9});
        s.execute(
            "sim.study.create",
            &json!({"id": "nl", "name": NONLINEAR_STUDY_NAME, "bodies": bodies, "material": material, "analysis": {"kind": "nonlinear_static"},
                "contacts": [contact.clone()],
                "constraints": [{"kind": "fixed", "name": "Base", "face_refs": [{"body": 0, "face": "F3:-z"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Push", "face_refs": [{"body": 1, "face": "F3:+y"}], "force_n": [0.0, -100.0, 0.0]}]}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(study.is_multibody() && study.analysis.is_nonlinear() && !study.use_cad_material);
        assert!(crate::study_readiness(&study, None).is_ok());

        // Setup: settings, plasticity, contact pairs and suggestions draw without acting.
        let mut st = State { open: true, selected_study_id: Some("nl".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        st.tie_suggestions_study = Some("nl".into());
        st.tie_suggestions = vec![
            WireTieSuggestion {
                main: r(1, "F3:-y"),
                secondary: r(0, "F3:+y"),
                main_body_id: "1".into(),
                secondary_body_id: "0".into(),
                gap_m: 0.0,
                overlap_area_m2: 1e-4,
                exact: true,
            },
            WireTieSuggestion {
                main: r(0, "F3:+x"),
                secondary: r(1, "F3:+x"),
                main_body_id: "0".into(),
                secondary_body_id: "1".into(),
                gap_m: 5e-5,
                overlap_area_m2: 1e-5,
                exact: false,
            },
        ];
        assert!(suggestion_confirmed(&study, &st.tie_suggestions[0]), "a confirmed contact pair is not suggested again");
        assert!(!suggestion_confirmed(&study, &st.tie_suggestions[1]));
        assert!(frame(&mut st, &s).is_empty());
        let from_suggestion = contact_from_suggestion(&study, &st.tie_suggestions[1]);
        assert_eq!(from_suggestion.name, "Contact 2");
        assert_eq!((from_suggestion.friction, from_suggestion.penalty_scale), (0.0, None));
        let picks = Picks { names: vec!["F3:+y".into(), "F3:-y".into()], refs: vec![r(0, "F3:+y"), r(1, "F3:-y")], labels: body_labels(&study) };
        let manual = contact_from_picks(&study, &picks).unwrap();
        assert_eq!((manual.main, manual.secondary), (vec![r(0, "F3:+y")], vec![r(1, "F3:-y")]));
        assert!(contact_from_picks(&study, &Picks { refs: vec![r(0, "F3:+y")], ..picks.clone() }).is_none());
        // Every suggested or picked pair passes the engine's validation.
        let mut next = study.clone();
        next.contacts.extend([from_suggestion, contact_from_picks(&study, &picks).map(|c| WireContact { name: "Contact 3".into(), ..c }).unwrap()]);
        s.execute("sim.study.update", &json!({"id": "nl", "contacts": next.contacts})).unwrap();

        // Switching away from Nonlinear drops the contact pairs in the same, accepted update.
        let params = kind_switch_params(&next, StudyKind::Static);
        assert_eq!(params["contacts"], json!([]));
        assert!(kind_switch_params(&next, StudyKind::Nonlinear).get("contacts").is_none());
        assert!(kind_switch_params(&study_without_contacts(&next), StudyKind::Modal).get("contacts").is_none());
        // Dropping a body drops its contact pairs (they need two bodies).
        let fewer = without_body(&next, 1).study;
        assert!(fewer.contacts.is_empty());
        let (cmd, params) = bodies_update(&fewer);
        assert_eq!(params["contacts"], json!([]));
        s.execute(&cmd, &params).unwrap();
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "static"}})).unwrap();

        // Results: the nonlinear card, contacts table, curve and scrubber; scrubbing and playing send nothing.
        let mut st = crate::tests_support::armed_nonlinear_state(&s, "nl", &a.world_name);
        assert!(frame(&mut st, &s).is_empty());
        st.set_active_increment(1);
        st.set_anim_playing(true);
        st.probe_mode = true;
        st.quantity = ResultQuantity::ContactPressure;
        st.rebuild_overlay();
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.active_increment, Some(1), "drawing keeps the chosen increment");

        // The new-study row with Nonlinear chosen.
        let mut st = State { open: true, draft_kind: StudyKind::Nonlinear, creating_study: true, ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(default_study_name(StudyKind::Nonlinear), NONLINEAR_STUDY_NAME);
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
        assert_eq!(STUDY_TYPES.get(StudyKind::Nonlinear.index()), Some(&"Nonlinear"));
    }

    fn study_without_contacts(study: &FeaStudy) -> FeaStudy {
        FeaStudy { contacts: Vec::new(), ..study.clone() }
    }

    #[test]
    fn plasticity_toggles_a_default_hardening_only_with_a_yield_strength() {
        let steel = preset_material(0);
        assert!(steel.yield_pa.is_some() && steel.hardening_modulus_pa.is_none());
        let on = with_plasticity(&steel, true).unwrap();
        assert_eq!(on.hardening_modulus_pa, Some(DEFAULT_HARDENING_FRACTION * steel.young_pa));
        assert!(with_plasticity(&on, true).is_none(), "already on: nothing to change");
        assert_eq!(with_plasticity(&on, false).unwrap().hardening_modulus_pa, None);
        assert!(with_plasticity(&steel, false).is_none());
        let brittle = WireMaterial { yield_pa: None, ..steel.clone() };
        assert!(with_plasticity(&brittle, true).is_none(), "no yield strength, no plasticity");
        // The default passes the engine's material check on a nonlinear study.
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "nl", "name": "NL", "body": "Bar", "material": on, "analysis": {"kind": "nonlinear_static"}}))
            .unwrap();
        let mut st = State { open: true, selected_study_id: Some("nl".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        // Following the CAD material: the plasticity editor gives way to a hint.
        s.execute("sim.study.update", &json!({"id": "nl", "use_cad_material": true})).unwrap();
        assert!(frame(&mut st, &s).is_empty());
        // A drop test takes the same control (its elastic-above-yield warning asks for it), and
        // the engine accepts the plastic material there; a linear static study does not show it.
        assert!(takes_plasticity(&WireAnalysisType::drop_test_default()) && takes_plasticity(&WireAnalysisType::nonlinear_default()));
        assert!(!takes_plasticity(&WireAnalysisType::Static));
        s.execute("sim.study.create", &json!({"id": "drop", "name": "Drop", "body": "Bar", "material": on, "analysis": {"kind": "drop_test"}}))
            .unwrap();
        let mut st = State { open: true, selected_study_id: Some("drop".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
    }

    #[test]
    fn arc_length_card_uses_the_requested_load_and_shared_worker_tolerances() {
        let mut session = bar_session();
        session
            .execute(
                "sim.study.create",
                &json!({
                    "id": "arc", "name": "Arc", "body": "Bar",
                    "analysis":{"kind":"nonlinear_static","arc_length":{"max_load_factor":1.5}}
                }),
            )
            .unwrap();
        let study = first_study(&session);
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "arc", "Bar");
        let summary = &mut std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).summary;
        summary.nonlinear.as_mut().unwrap().final_load_factor = 1.2;
        summary.min_safety_factor = None;
        let (_, texts) = body_frame(|ui, _| show_results_section(&mut st, Some(&study), ui, &mut false));
        assert!(texts.iter().any(|t| t.contains("λ = 1.2000") && t.contains("λ = 1.5000")), "{texts:?}");
        assert!(!texts.iter().any(|t| t.starts_with("Converged:") || t.contains("yield strength")));
        let mut nl = crate::tests_support::sample_nonlinear_summary();
        for reached in [0.6, 0.59995, 0.6005] {
            nl.final_load_factor = reached;
            assert!(nonlinear_result_lines_at(&nl, 0.6).iter().all(|(_, warn)| !warn));
        }
        for reached in [0.599, 0.602, f64::NAN] {
            nl.final_load_factor = reached;
            assert!(nonlinear_result_lines_at(&nl, 0.6)[0].1);
        }
    }

    #[test]
    fn nonlinear_result_text_table_curve_and_scrubber_label() {
        let nl = crate::tests_support::sample_nonlinear_summary();
        let lines = nonlinear_result_lines(&nl);
        assert_eq!(lines[0], ("Converged: 4 increments (13 iters, 1 cutbacks)".to_owned(), false));
        assert_eq!(lines[1], ("Max Plastic Strain: 1.20%".to_owned(), false));
        assert_eq!(lines.len(), 2);
        let partial = WireNonlinearSummary { final_load_factor: 0.6, max_plastic_strain: 0.0, nonlinear_geometry: false, ..nl.clone() };
        let lines = nonlinear_result_lines(&partial);
        assert_eq!(lines[1], ("Stopped at 60% of the full load (λ = 0.600)".to_owned(), true));
        assert_eq!(lines[2].0, "Max Plastic Strain: 0.00% (elastic)");
        assert_eq!(lines[3].0, "Small deformation (large deformation off)");
        let hostile = WireNonlinearSummary { final_load_factor: f64::NAN, max_plastic_strain: f64::INFINITY, ..nl.clone() };
        assert_eq!(nonlinear_result_lines(&hostile)[1].0, "Max Plastic Strain: 0.00% (elastic)");

        assert_eq!(contact_table_rows(&nl), vec![["Contact 1".to_owned(), "30/40".to_owned(), "30".to_owned(), "1000".to_owned()]]);

        // The curve: origin at the plot's lower left, the full load at its upper right.
        let rect = Rect::from_min_size(pos2(0.0, 0.0), LOAD_CURVE_SIZE);
        let points = load_curve_points(&nl.history, rect);
        assert_eq!(points.len(), nl.history.len() + 1);
        assert_eq!(points[0], pos2(14.0, 96.0));
        assert_eq!(points[4], pos2(226.0, 14.0));
        assert_eq!(points[2], pos2(120.0, 55.0));
        let bad: Vec<WireIncrementPoint> = [f64::NAN, f64::NEG_INFINITY, -2.0]
            .iter()
            .map(|v| WireIncrementPoint { load_factor: *v, max_displacement_m: *v, max_von_mises_pa: *v, reaction_force_mag_n: *v, iterations: 0 })
            .collect();
        assert!(load_curve_points(&bad, rect).iter().all(|p| *p == pos2(14.0, 96.0)), "non-finite points sit at the origin");
        assert_eq!(load_curve_points(&[], rect), vec![pos2(14.0, 96.0)]);

        assert_eq!(increment_label(2, 3, 1.0), "Increment 3/3  λ = 1.000");
        assert_eq!(increment_label(0, 3, f64::NAN), "Increment 1/3  λ = —");
    }

    // ----- Phase 4C: transient thermal and harmonic -----

    #[test]
    fn transient_and_harmonic_settings_fit_what_the_engine_accepts() {
        let transient =
            |end: f64, dt: f64, t0: f64, theta: f64| WireAnalysisType::TransientThermal { end_time_s: end, dt_s: dt, initial_temp_c: t0, theta };
        assert_eq!(fit_transient(600.0, 10.0, 20.0, 1.0), transient(600.0, 10.0, 20.0, 1.0));
        let WireAnalysisType::TransientThermal { dt_s, .. } = fit_transient(10.0, 1e-6, 20.0, 1.0) else { panic!("transient") };
        assert!((dt_s - 0.01).abs() < 1e-15 && 10.0 / dt_s <= 1000.0, "at most 1000 steps: {dt_s}");
        assert_eq!(fit_transient(10.0, 50.0, 20.0, 1.0), transient(10.0, 10.0, 20.0, 1.0), "the step fits in the span");
        let fitted = fit_transient(0.0, 0.0, -500.0, 0.2);
        let WireAnalysisType::TransientThermal { end_time_s, dt_s, initial_temp_c, theta } = fitted else { panic!("transient") };
        assert_eq!((end_time_s, initial_temp_c, theta), (MIN_TRANSIENT_END_TIME_S, -273.15, 0.5));
        assert!((dt_s - 1e-6).abs() < 1e-18 && end_time_s / dt_s <= 1000.0, "{dt_s}");
        // Every span keeps its shortest step within the limit despite rounding.
        for end in [1e-3, 0.3, 7.0, 10.0, 123.456, 600.0, 1e9] {
            let WireAnalysisType::TransientThermal { end_time_s, dt_s, .. } = fit_transient(end, 0.0, 20.0, 1.0) else { panic!("transient") };
            assert!(end_time_s / dt_s <= 1000.0, "{end_time_s} / {dt_s}");
        }
        assert_eq!(fit_transient(1e12, 1e12, 1e9, 3.0), transient(1e9, 1e9, 10_000.0, 1.0));
        assert_eq!(fit_transient(f64::NAN, f64::INFINITY, f64::NAN, f64::NAN), StudyKind::TransientThermal.default_analysis());

        let harmonic =
            |a: f64, b: f64, n: u32, z: f64| WireAnalysisType::Harmonic { start_hz: a, stop_hz: b, points: n, damping_ratio: z, log_spacing: true };
        assert_eq!(fit_harmonic(10.0, 1000.0, 25, 0.02, true), harmonic(10.0, 1000.0, 25, 0.02));
        assert_eq!(fit_harmonic(100.0, 50.0, 25, 0.02, true), harmonic(100.0, 100.0, 1, 0.02), "one frequency, one point");
        assert_eq!(fit_harmonic(10.0, 20.0, 1, 0.02, true), harmonic(10.0, 20.0, 2, 0.02), "a span needs two points");
        assert_eq!(fit_harmonic(10.0, 20.0, 500, 3.0, true), harmonic(10.0, 20.0, 200, 1.0));
        assert_eq!(fit_harmonic(0.0, 1e12, 25, -1.0, true), harmonic(MIN_HARMONIC_HZ, 1e8, 25, 0.0));
        let defaults = fit_harmonic(f64::NAN, f64::NAN, 25, f64::NAN, false);
        assert_eq!(defaults, StudyKind::Harmonic.default_analysis());

        // Every fitted setting passes the engine's validation.
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({"id": "tr", "name": "T", "body": "Bar", "analysis": {"kind": "transient_thermal", "end_time_s": 60.0, "dt_s": 1.0}}),
        )
        .unwrap();
        for a in [fit_transient(10.0, 1e-6, 20.0, 1.0), fit_transient(0.0, 0.0, -500.0, 0.2), fit_transient(1e12, 1e12, 1e9, 3.0)] {
            s.execute("sim.study.update", &json!({"id": "tr", "analysis": a})).unwrap();
        }
        for a in [fit_harmonic(100.0, 50.0, 25, 0.02, true), fit_harmonic(10.0, 20.0, 1, 0.02, false), fit_harmonic(0.0, 1e12, 500, 3.0, true)] {
            s.execute("sim.study.update", &json!({"id": "tr", "analysis": a})).unwrap();
        }

        assert_eq!(transient_steps_text(600.0, 10.0), "60 time steps");
        assert_eq!(transient_steps_text(60.0, 7.0), "9 time steps");
        assert_eq!(transient_steps_text(1.0, 1.0), "1 time step");
        assert_eq!(transient_steps_text(f64::NAN, 1.0), "—");
        assert_eq!(transient_steps_text(1.0, 0.0), "—");
    }

    #[test]
    fn specific_heat_shows_only_for_a_study_storing_heat() {
        let mut study: FeaStudy = serde_json::from_value(json!({"id": "t", "name": "T", "body": "Bar", "material": preset_material(0)})).unwrap();
        for (kind, stores) in
            [(StudyKind::Thermal, false), (StudyKind::ThermalStress, false), (StudyKind::TransientThermal, true), (StudyKind::Cfd, false)]
        {
            study.analysis = kind.default_analysis();
            assert_eq!(crate::needs_specific_heat(&study), stores, "{kind:?}");
        }
        // Airflow stores heat only while it heats the solid.
        if let WireAnalysisType::CfdFlow { thermal_coupling, solid_heat_power_w, .. } = &mut study.analysis {
            (*thermal_coupling, *solid_heat_power_w) = (true, 5.0);
        }
        assert!(crate::needs_specific_heat(&study));
        let steel = WireMaterial {
            conductivity_w_m_k: Some(50.0),
            thermal_expansion_1_k: Some(12e-6),
            specific_heat_j_kg_k: Some(490.0),
            ..preset_material(0)
        };
        assert_eq!(thermal_material_text(&steel, false), "k = 50 W/(m·K), α = 12 µ/K");
        assert_eq!(thermal_material_text(&steel, true), "k = 50 W/(m·K), α = 12 µ/K, c = 490 J/(kg·K)");
        let bare = WireMaterial { specific_heat_j_kg_k: Some(f64::NAN), ..steel.clone() };
        assert!(thermal_material_text(&bare, true).ends_with("c = — J/(kg·K)"));
        // A heated airflow study takes only a finite, positive specific heat.
        assert_eq!(crate::material_gap_of(&study, &steel), None);
        assert_eq!(crate::material_gap_of(&study, &bare), Some(crate::MaterialGap::SpecificHeat));
        let zero = WireMaterial { specific_heat_j_kg_k: Some(0.0), ..steel };
        assert_eq!(crate::material_gap_of(&study, &zero), Some(crate::MaterialGap::SpecificHeat));
    }

    #[test]
    fn transient_and_harmonic_result_lines_charts_and_scrubber_labels() {
        let close = |a: egui::Pos2, b: egui::Pos2| (a - b).length() < 1e-3;
        let tr = crate::tests_support::sample_transient_summary();
        assert_eq!(transient_result_lines(&tr), ["Time: 0 … 60 s, 6 steps (dt 10 s)", "Start: 20.0 °C", "Temperature (end time): 20.0 °C … 90.0 °C"]);
        // A cooling part (100 °C down to 46 °C): its hottest was the start, and a time step the
        // solver evened to equal steps shows both values.
        let cooling = WireTransientThermalSummary {
            end_time_s: 120.0,
            dt_s: 35.0,
            step_count: 4,
            initial_temp_c: 100.0,
            min_temperature_c: 41.0,
            max_temperature_c: 46.0,
            actual_dt_s: Some(30.0),
            overall_min_temperature_c: Some(41.0),
            overall_max_temperature_c: Some(100.0),
            ..tr.clone()
        };
        assert_eq!(
            transient_result_lines(&cooling),
            [
                "Time: 0 … 120 s, 4 steps (dt 35 s, evened to 30 s)",
                "Start: 100.0 °C",
                "Temperature (all saved times): 41.0 °C … 100.0 °C",
                "Temperature (end time): 41.0 °C … 46.0 °C"
            ]
        );
        let rect = Rect::from_min_size(pos2(0.0, 0.0), LOAD_CURVE_SIZE);
        let (max_line, min_line) = temperature_chart_points(&tr.history, rect);
        assert_eq!((max_line.len(), min_line.len()), (7, 7));
        // Plot: (14, 14) to (226, 96); 20 °C at the bottom, 90 °C at the top.
        assert!(close(max_line[0], pos2(14.0, 96.0)) && close(max_line[6], pos2(226.0, 14.0)));
        assert!(close(max_line[3], pos2(120.0, 55.0)), "{:?}", max_line[3]);
        assert!(min_line.iter().zip(&max_line).skip(1).all(|(lo, hi)| (*lo - *hi).length() > 1.0));
        assert!(close(min_line[6], pos2(226.0, 96.0)));
        assert_eq!(time_cursor_left(&tr.history, rect, 30.0), Some(120.0));
        assert_eq!(time_cursor_left(&tr.history, rect, 1e9), Some(226.0));
        assert_eq!(time_cursor_left(&tr.history, rect, f64::NAN), None);
        // Hostile history: non-finite points are left out, a flat or empty one draws mid-plot.
        let bad = |v: f64| WireTimeTempPoint { time_s: v, min_temperature_c: v, max_temperature_c: v };
        let (hi, lo) = temperature_chart_points(&[bad(f64::NAN), bad(f64::INFINITY), bad(5.0)], rect);
        assert_eq!((hi.len(), lo.len()), (1, 1));
        assert!(close(hi[0], pos2(120.0, 55.0)), "{:?}", hi[0]);
        assert_eq!(temperature_chart_points(&[], rect), (Vec::new(), Vec::new()));

        let h = crate::tests_support::sample_harmonic_summary();
        let lines = harmonic_result_lines(&h);
        assert_eq!(lines[0], ("Sweep: 10 … 500 Hz, 5 points, ζ = 2.0%".to_owned(), false));
        assert_eq!(lines[1], ("Peak: 0.4 mm at 250 Hz".to_owned(), false));
        assert_eq!(lines[2], ("Phase at peak: -90°".to_owned(), false));
        assert_eq!(lines.len(), 3);
        let edge = WireHarmonicSummary { peak_frequency_hz: 500.0, ..h.clone() };
        assert!(harmonic_result_lines(&edge).last().is_some_and(|(text, warn)| *warn && text.contains("outside")));
        let hostile = WireHarmonicSummary { peak_frequency_hz: f64::NAN, peak_amplitude_m: f64::INFINITY, damping_ratio: f64::NAN, ..h.clone() };
        assert!(harmonic_result_lines(&hostile)[0].0.ends_with("ζ = —"));
        assert_eq!(harmonic_result_lines(&hostile)[1].0, "Peak: — mm at — Hz");

        let points = frf_chart_points(&h.sweep, rect);
        assert_eq!(points.len(), 5);
        assert!(close(points[3], pos2(14.0 + 240.0 / 490.0 * 212.0, 14.0)), "the peak at the top: {:?}", points[3]);
        assert!(close(points[4], pos2(226.0, 96.0 - 2e-6 / 4e-4 * 82.0)));
        assert_eq!(frequency_left(&h.sweep, rect, 10.0), Some(14.0));
        assert_eq!(frequency_left(&h.sweep, rect, f64::NEG_INFINITY), None);
        assert_eq!(nearest_sweep_point(&h.sweep, 240.0), Some(3));
        assert_eq!(nearest_sweep_point(&h.sweep, f64::NAN), None);
        let mut gappy = h.sweep.clone();
        gappy[1].max_amplitude_m = f64::NAN;
        let points = frf_chart_points(&gappy, rect);
        assert_eq!(points.len(), 4);
        assert_eq!(frf_point_at(&gappy, &points, 1), None, "a non-finite point has no dot");
        assert_eq!(frf_point_at(&gappy, &points, 3), points.get(2).copied(), "later dots shift past the gap");
        assert_eq!(nearest_sweep_point(&gappy, 100.0), Some(0), "the gap is skipped: 10 Hz is nearer than 200 Hz");
        assert!(frf_chart_points(&[], rect).is_empty());

        assert_eq!(sweep_label(SweepKind::Time, 1, 3, Some(30.0)), "Frame 2/3  t = 30 s");
        assert_eq!(sweep_label(SweepKind::Frequency, 2, 4, Some(250.0)), "Frame 3/4  f = 250 Hz");
        assert_eq!(sweep_label(SweepKind::Frequency, 0, 4, None), "Frame 1/4  f = — Hz");
        assert_eq!(sweep_label(SweepKind::Time, 0, 1, Some(f64::NAN)), "Frame 1/1  t = — s");
    }

    #[test]
    fn transient_and_harmonic_study_cards_render_settings_and_results_without_actions() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "tr", "name": TRANSIENT_THERMAL_STUDY_NAME, "body": "Bar", "analysis": StudyKind::TransientThermal.default_analysis(),
                "loads": [{"kind": "heat_generation", "name": "Coil", "power_w_m3": 1e6}]}),
        )
        .unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "h", "name": HARMONIC_STUDY_NAME, "body": "Bar", "analysis": StudyKind::Harmonic.default_analysis(),
                "loads": [{"kind": "force_on_faces", "name": "Shaker", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, 5.0]}]}),
        )
        .unwrap();
        for (id, kind) in [("tr", StudyKind::TransientThermal), ("h", StudyKind::Harmonic)] {
            let study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|x| x.id == id).unwrap();
            assert_eq!(StudyKind::of(&study.analysis), kind);
            // The setup draws (CAD material, then the editable override with c_p) without acting.
            let mut st = State { open: true, selected_study_id: Some(id.into()), ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
            s.execute("sim.study.update", &json!({"id": id, "use_cad_material": false})).unwrap();
            assert!(frame(&mut st, &s).is_empty());
        }

        // Results: the cards, charts and scrubbers; scrubbing, playing and vibrating send nothing.
        let mut st = crate::tests_support::armed_transient_state(&s, "tr", "Bar");
        assert!(frame(&mut st, &s).is_empty());
        st.set_active_increment(1);
        st.set_anim_playing(true);
        st.probe_mode = true;
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.active_increment, Some(1), "drawing keeps the chosen time");
        let mut st = crate::tests_support::armed_harmonic_state(&s, "h", "Bar");
        assert!(frame(&mut st, &s).is_empty());
        st.set_harmonic_vibrate(true);
        st.set_anim_playing(true);
        st.set_active_increment(0);
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.active_increment, Some(0), "drawing keeps the chosen frequency");

        // The new-study row with each new kind chosen.
        for kind in [StudyKind::TransientThermal, StudyKind::Harmonic] {
            let mut st = State { open: true, draft_kind: kind, creating_study: true, ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
        }
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
        assert_eq!(STUDY_TYPES.get(StudyKind::TransientThermal.index()), Some(&"Transient"));
        assert_eq!(STUDY_TYPES.get(StudyKind::Harmonic.index()), Some(&"Harmonic"));
        assert_eq!(default_study_name(StudyKind::TransientThermal), TRANSIENT_THERMAL_STUDY_NAME);
        assert_eq!(default_study_name(StudyKind::Harmonic), HARMONIC_STUDY_NAME);
    }

    /// Every text the frame `out` paints, with its screen rectangle.
    fn painted_texts(out: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, acc: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(text) => acc.push((text.galley.text().to_owned(), text.visual_bounding_rect())),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, acc)),
                _ => {}
            }
        }
        let mut acc = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut acc);
        }
        acc
    }

    /// A bar with a `len` user parameter (when `with_param`) and a ready static study `bar`.
    fn sweep_session(with_param: bool) -> (Session, FeaStudy) {
        let mut s = bar_session();
        if with_param {
            s.execute("parameters.add", &json!({"name": "len", "expression": "100 mm"})).unwrap();
        }
        s.execute(
            "sim.study.create",
            &json!({"id": "bar", "name": "Bar", "body": "Bar", "constraints": [named_bc(0, "F1:-x")], "loads": [named_load(0, "F1:+x")]}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        (s, study)
    }

    /// One headless frame of the sweep card's body on `ctx` with `events`.
    fn sweep_frame(
        ctx: &egui::Context,
        st: &mut State,
        session: &Session,
        study: &FeaStudy,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, Value)>, SweepActions, Vec<(String, Rect)>) {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let mut actions = Vec::new();
        let mut asked = SweepActions::default();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ui.set_width(PANEL_WIDTH - 40.0);
            sweep_body(st, session, study, ui, &mut actions, &mut asked);
        });
        out.textures_delta.clear();
        let texts = painted_texts(&out);
        (actions, asked, texts)
    }

    #[test]
    fn sweep_card_hints_at_parameters_when_the_design_has_none() {
        let (s, study) = sweep_session(false);
        assert!(fx_engine_fea::sweep::list_user_parameters(&s.doc).is_empty());
        let mut st = State { open: true, ..Default::default() };
        let ctx = egui::Context::default();
        let (actions, asked, texts) = sweep_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(actions.is_empty() && !asked.run && !asked.cancel);
        assert!(texts.iter().any(|(t, _)| t == SWEEP_NO_PARAMS_HINT), "the hint shows: {texts:?}");
        assert!(!texts.iter().any(|(t, _)| t == "Run Sweep"), "nothing to sweep, so no Run Sweep");
        assert!(st.sweep_param.is_empty());
        // The defaults the card opens with.
        assert_eq!((st.sweep_min, st.sweep_max, st.sweep_steps), (5.0, 20.0, 5));
        // The whole card draws its collapsed header without asking for anything.
        assert!(frame(&mut st, &s).is_empty());
    }

    #[test]
    fn sweep_report_shows_a_table_and_chart_and_apply_sets_the_parameter() {
        let (s, study) = sweep_session(true);
        let point = |value: f64, stress_mpa: f64| {
            let mut p = SweepPoint::new(value, format!("{value} mm"));
            p.mass_kg = Some(0.0785 * value / 10.0);
            p.max_von_mises_pa = Some(stress_mpa * 1e6);
            p.min_safety_factor = Some(250.0 / stress_mpa);
            p
        };
        let report = SweepReport {
            study_id: "bar".into(),
            parameter: "len".into(),
            unit: "mm".into(),
            original_expression: "100 mm".into(),
            points: vec![point(10.0, 40.0), SweepPoint::failed(15.0, "15 mm", "rebuild failed"), point(20.0, 25.0)],
            warnings: Vec::new(),
            provisional_feasibility: false,
        };
        assert_eq!(SweepMetric::for_report(&report), Some(SweepMetric::Stress));
        // A transient sweep heads with the hottest over all saved times; an older worker's
        // points (end time only) head with the end-time temperature, never claimed as the peak.
        let transient = |all_time: Option<f64>| {
            let mut p = SweepPoint::new(10.0, "10 mm");
            (p.max_temperature_c, p.final_temperature_c) = (all_time, Some(46.0));
            SweepReport { points: vec![p], ..report.clone() }
        };
        assert_eq!(SweepMetric::for_report(&transient(Some(100.0))), Some(SweepMetric::Temperature));
        let older = transient(None);
        assert_eq!(SweepMetric::for_report(&older), Some(SweepMetric::FinalTemperature));
        assert_eq!((SweepMetric::FinalTemperature.header(), SweepMetric::FinalTemperature.value(&older.points[0])), ("End temp (°C)", Some(46.0)));
        let mut st = State { open: true, sweep_report: Some(report.clone()), ..Default::default() };

        let ctx = egui::Context::default();
        let (actions, asked, texts) = sweep_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(actions.is_empty() && !asked.run, "drawing alone sends nothing");
        assert_eq!(st.sweep_param, "len", "the only user parameter is picked");
        let has = |want: &str| texts.iter().any(|(t, _)| t == want);
        for want in ["Value", "Mass (g)", "SF", "10 mm", "20 mm", "failed", "Run Sweep", "6.25", "40", "25", "Steps (2–25)"] {
            assert!(has(want), "`{want}` shows: {texts:?}");
        }
        // The metric heads the table column and labels the chart.
        assert_eq!(texts.iter().filter(|(t, _)| t == "Stress (MPa)").count(), 2);
        // Only the two solved points carry an Apply button.
        let applies: Vec<Rect> = texts.iter().filter(|(t, _)| t == "Apply").map(|(_, r)| *r).collect();
        assert_eq!(applies.len(), 2);

        // The chart: two dots, rising swept value left to right, falling stress downwards.
        let rect = Rect::from_min_size(pos2(0.0, 0.0), SWEEP_CHART_SIZE);
        assert_eq!(SWEEP_CHART_SIZE, Vec2::new(240.0, 105.0));
        let pts = sweep_chart_points(&report, SweepMetric::Stress, rect);
        assert_eq!(pts.len(), 2);
        assert!(pts[0].x < pts[1].x && pts[0].y < pts[1].y, "{pts:?}");
        assert!(pts.iter().all(|p| rect.contains(*p)));

        // Clicking the first point's Apply sets the parameter to its expression.
        let at = applies[0].center();
        let press =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        let _ = sweep_frame(&ctx, &mut st, &s, &study, vec![egui::Event::PointerMoved(at)]);
        let _ = sweep_frame(&ctx, &mut st, &s, &study, vec![press(true)]);
        let (actions, _, _) = sweep_frame(&ctx, &mut st, &s, &study, vec![press(false)]);
        assert_eq!(actions, vec![("parameters.change".to_owned(), json!({"name": "len", "expression": "10 mm"}))]);
        assert_eq!(sweep_apply_action(&report, &report.points[2]).1, json!({"name": "len", "expression": "20 mm"}));

        // Another study's report is not shown.
        st.sweep_report = Some(SweepReport { study_id: "other".into(), ..report });
        let (_, _, texts) = sweep_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(!texts.iter().any(|(t, _)| t == "Apply"));
    }

    /// One headless frame of `body` alone, with its actions and painted texts.
    fn body_frame(mut body: impl FnMut(&mut egui::Ui, &mut Vec<(String, Value)>)) -> (Vec<(String, Value)>, Vec<String>) {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            ui.set_width(PANEL_WIDTH - 40.0);
            body(ui, &mut actions);
        });
        out.textures_delta.clear();
        (actions, painted_texts(&out).into_iter().map(|(t, _)| t).collect())
    }

    #[test]
    fn fatigue_and_shell_setup_send_only_what_the_engine_accepts() {
        let mut s = bar_session();
        let bc = vec![named_bc(0, "F1:-x")];
        s.execute("sim.study.create", &json!({"id": "fat", "name": "Fat", "body": "Bar", "constraints": bc})).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);

        // The strengths are those on record for the material, and pass validation.
        let materials = crate::solve_materials(&s, &study);
        let fatigue = default_fatigue(&materials).unwrap();
        assert_eq!((fatigue.load_ratio, fatigue.mean_stress, fatigue.design_cycles), (-1.0, WireMeanStressCorrection::Goodman, 1e6));
        assert_eq!((fatigue.ultimate_pa, fatigue.endurance_pa, fatigue.endurance_cycles), (400e6, 170e6, 1e6));
        assert_eq!(fatigue.surface, Some(FatigueSurface::HotRolled), "the usual form of A36");
        // This was 400 MPa and half of it for a material without a yield strength: a guess.
        let no_yield = WireMaterial { yield_pa: None, ..study.material.clone() };
        assert_eq!(default_fatigue(&[("Bar".to_owned(), no_yield)]), None);
        let (cmd, params) = fatigue_update(&study, &fatigue).unwrap();
        s.execute(&cmd, &params).unwrap();
        let shell = WireShellSection { face_names: Vec::new(), thickness_m: DEFAULT_SHELL_THICKNESS_M, offset: 0.0 };
        let (cmd, params) = shell_update(&study, &shell).unwrap();
        s.execute(&cmd, &params).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert_eq!((study.fatigue.as_ref(), study.shell.as_ref()), (Some(&fatigue), Some(&shell)));

        // An unchanged or refused value sends nothing.
        assert!(fatigue_update(&study, &fatigue).is_none() && shell_update(&study, &shell).is_none());
        for bad in [
            WireFatigueConfig { load_ratio: 1.0, ..fatigue.clone() },
            WireFatigueConfig { endurance_pa: fatigue.ultimate_pa * 2.0, ..fatigue.clone() },
            WireFatigueConfig { ultimate_pa: f64::NAN, ..fatigue.clone() },
            WireFatigueConfig { design_cycles: 0.0, ..fatigue.clone() },
            WireFatigueConfig { endurance_cycles: 10.0, ..fatigue.clone() },
        ] {
            assert!(fatigue_update(&study, &bad).is_none(), "{bad:?}");
        }
        for bad in [0.0, -1.0, 11.0, f64::INFINITY] {
            assert!(shell_update(&study, &WireShellSection { thickness_m: bad, ..shell.clone() }).is_none(), "{bad}");
        }
        assert!(shell_update(&study, &WireShellSection { offset: 0.7, ..shell.clone() }).is_none());
        // A custom ratio and a picked face set are sent and accepted.
        let (cmd, params) =
            fatigue_update(&study, &WireFatigueConfig { load_ratio: 0.5, mean_stress: WireMeanStressCorrection::Gerber, ..fatigue.clone() }).unwrap();
        s.execute(&cmd, &params).unwrap();
        let (cmd, params) = shell_update(&study, &WireShellSection { face_names: vec!["F1:+z".into()], ..shell.clone() }).unwrap();
        s.execute(&cmd, &params).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);

        // Drawing the sections asks for nothing and shows every control.
        let picks = Picks::default();
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| {
            show_shell_section(&mut drafts, &study, &picks, ui, actions);
            show_fatigue_section(&mut drafts, &mut FatigueDrafts::new(), &study, &materials, ui, actions);
        });
        assert!(actions.is_empty(), "{actions:?}");
        for needle in [
            "Thin-Wall Shell",
            "Thickness:",
            "Pick Faces",
            "Faces: F1:+z",
            "Fatigue (S–N)",
            "Enable",
            "Load ratio:",
            "Custom",
            "Gerber",
            "SWT",
            "S–N curve: assumed from S_ut and S_e",
            "Add Point",
            "Design curve",
            "Small notches:",
            "Steel",
            "S_ut:",
            "S_e:",
            "Design N:",
        ] {
            assert!(texts.iter().any(|t| t.contains(needle)), "lacks `{needle}`: {texts:?}");
        }
        assert!(offers_shell(&study));
        assert!(!texts.iter().any(|t| t.contains("All Faces")), "no every-face shell: {texts:?}");
        assert!(!crate::shell_needs_faces(&study));
        assert!(crate::study_readiness(&study, Some(7850.0)).is_err_and(|e| !e.contains("needs its faces")), "picked faces are enough");

        // A shell with no faces asks for them and Solve waits: every face of the solid would be a
        // closed box of full-thickness shells, several times too stiff.
        let mut unpicked = study.clone();
        unpicked.shell = Some(WireShellSection { face_names: Vec::new(), ..shell.clone() });
        assert!(crate::shell_needs_faces(&unpicked));
        let err = crate::study_readiness(&unpicked, Some(7850.0)).unwrap_err();
        assert!(err.contains("needs its faces") && err.contains("Pick Faces"), "{err}");
        let (_, texts) = body_frame(|ui, actions| show_shell_section(&mut drafts, &unpicked, &picks, ui, actions));
        assert!(texts.iter().any(|t| t.starts_with("Faces: none yet")), "{texts:?}");

        // Leaving a stress study drops the fatigue evaluation, and the shell outside static and
        // modal studies, in the same accepted update.
        let params = kind_switch_params(&study, StudyKind::Modal);
        assert_eq!((params.get("clear_fatigue"), params.get("clear_shell")), (Some(&json!(true)), None));
        let thermal = kind_switch_params(&study, StudyKind::Thermal);
        assert_eq!((thermal.get("clear_fatigue"), thermal.get("clear_shell")), (Some(&json!(true)), Some(&json!(true))));
        let nonlinear = kind_switch_params(&study, StudyKind::Nonlinear);
        assert_eq!((nonlinear.get("clear_fatigue"), nonlinear.get("clear_shell")), (None, Some(&json!(true))));
        s.execute("sim.study.update", &thermal).unwrap();
        let switched = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(switched.fatigue.is_none() && switched.shell.is_none());
        assert!(!offers_shell(&switched));
        assert!(fatigue_update(&switched, &fatigue).is_none(), "a thermal study takes no fatigue evaluation");
        assert!(kind_switch_params(&switched, StudyKind::Static).get("clear_fatigue").is_none());
        // The whole card draws a stress study with both without asking for anything.
        s.execute("sim.study.update", &json!({"id": "fat", "analysis": {"kind": "static"}, "fatigue": fatigue, "shell": shell})).unwrap();
        let mut st = State { open: true, ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
    }

    /// The fatigue section of the study `fat`, driven by clicks and typing.
    struct FatiguePanel {
        session: Session,
        ctx: egui::Context,
        drags: DragDrafts,
        drafts: FatigueDrafts,
    }

    impl FatiguePanel {
        fn new(fatigue: Value) -> Self {
            let mut p = FatiguePanel::without();
            p.session.execute("sim.study.update", &json!({"id": "fat", "fatigue": fatigue})).unwrap();
            p
        }

        /// A study without a fatigue evaluation, its section folded open.
        fn without() -> Self {
            let mut session = bar_session();
            let bc = vec![named_bc(0, "F1:-x")];
            session.execute("sim.study.create", &json!({"id": "fat", "name": "Fat", "body": "Bar", "constraints": bc})).unwrap();
            FatiguePanel { session, ctx: egui::Context::default(), drags: DragDrafts::new(), drafts: FatigueDrafts::new() }
        }

        fn saved(&self) -> WireFatigueConfig {
            self.study().fatigue.unwrap()
        }

        fn study(&self) -> FeaStudy {
            fx_engine_fea::load_studies(&self.session.doc).studies.remove(0)
        }

        /// One frame of the section; the actions run at once, like the panel's.
        fn frame(&mut self, events: Vec<egui::Event>) -> (usize, Vec<(String, Rect)>) {
            let study = fx_engine_fea::load_studies(&self.session.doc).studies.remove(0);
            let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
            let mut actions = Vec::new();
            let mut out = self.ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                ui.set_width(PANEL_WIDTH - 40.0);
                let materials = crate::solve_materials(&self.session, &study);
                show_fatigue_section(&mut self.drags, &mut self.drafts, &study, &materials, ui, &mut actions);
            });
            out.textures_delta.clear();
            for (cmd, params) in &actions {
                self.session.execute(cmd, params).unwrap();
            }
            let texts = painted_texts(&out);
            let clash = texts.iter().find(|(t, _)| t.contains("use of widget ID"));
            assert!(clash.is_none(), "{clash:?}");
            (actions.len(), texts)
        }

        fn texts(&mut self) -> Vec<String> {
            self.frame(Vec::new()).1.into_iter().map(|(t, _)| t).collect()
        }

        fn shows_line_starting_with(&mut self, prefix: &str) -> bool {
            self.texts().iter().any(|t| t.starts_with(prefix))
        }

        fn shows(&mut self, text: &str) -> bool {
            self.texts().iter().any(|t| t == text)
        }

        fn click_at(&mut self, at: egui::Pos2) -> usize {
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            [vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], Vec::new()].map(|e| self.frame(e).0).iter().sum()
        }

        /// Clicks the `nth` text that reads `label` and types `text` into the field it opens.
        fn enter(&mut self, label: &str, nth: usize, text: &str) -> (usize, Vec<String>) {
            let (_, texts) = self.frame(Vec::new());
            let at = texts.iter().filter(|(t, _)| t.trim() == label).nth(nth).unwrap_or_else(|| panic!("no `{label}`: {texts:?}")).1.center();
            let mut sent = self.click_at(at);
            if !text.is_empty() {
                let key = |pressed| egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                };
                for events in [vec![egui::Event::Text(text.to_owned())], vec![key(true)], vec![key(false)], Vec::new()] {
                    sent += self.frame(events).0;
                }
            }
            (sent, self.texts())
        }

        fn click(&mut self, label: &str) -> (usize, Vec<String>) {
            self.enter(label, 0, "")
        }

        fn undo(&mut self) {
            self.session.execute("edit.undo", &json!({})).unwrap();
        }
    }

    #[test]
    fn an_edited_curve_must_be_checked_after_a_material_change_and_undo_restores_the_warning() {
        let mut p = FatiguePanel::without();
        let material = |i| json!({"id": "fat", "material": preset_material(i), "use_cad_material": false});
        p.session.execute("sim.study.update", &material(2)).unwrap();
        p.click("Fatigue (S–N)");
        assert_eq!(p.click("Enable").0, 1);
        let mut typed = p.saved();
        typed.endurance_pa = 280e6;
        p.session.execute("sim.study.update", &json!({"id":"fat","fatigue": typed})).unwrap();
        let original = p.study().fatigue_materials;
        assert!(original.is_some());
        let warning = "Check the S–N curve and surface finish for the current materials before using this life estimate.";
        let confirm = "Confirm curve for current materials";
        assert!(!p.shows(warning));
        p.session.execute("sim.study.update", &material(1)).unwrap();
        assert!(p.shows(warning) && p.shows(confirm) && p.shows("Use Values for aluminium 6061-T6"));
        assert_eq!(p.click(confirm).0, 1);
        assert_eq!(p.saved(), typed);
        assert_ne!(p.study().fatigue_materials, original);
        assert!(!p.shows(warning));
        p.undo();
        assert_eq!(p.study().fatigue_materials, original);
        assert!(p.shows(warning));
        assert_eq!(p.click("Use Values for aluminium 6061-T6").0, 1);
        assert_eq!(p.saved().endurance_pa, 82e6);
        assert!(!p.shows(warning));
    }

    /// Enabling fatigue takes the strengths on record for the material, names their source, and is one
    /// step to undo. Other strengths than the material's, or guessed ones of an older version, are
    /// flagged, with a button for those on record.
    #[test]
    fn enabling_fatigue_takes_the_strengths_on_record_and_names_their_source() {
        const SOURCE: &str = "Filled in for ";
        const USE_KNOWN: &str = "Use Values for aluminium 6061-T6";
        const USED: &str = "S_e used: ";
        use {FatigueSurface as Surface, WireMeanStressCorrection as Mean};
        for (preset, strengths, surface, mean) in [
            (0, (400e6, 170e6, 1e6), Surface::HotRolled, Mean::Goodman),
            (1, (310e6, 82e6, 5e8), Surface::Machined, Mean::SmithWatsonTopper),
            (2, (945e6, 283e6, 1e7), Surface::Machined, Mean::Goodman),
        ] {
            let mut p = FatiguePanel::without();
            p.session.execute("sim.study.update", &json!({"id": "fat", "material": preset_material(preset), "use_cad_material": false})).unwrap();
            p.click("Fatigue (S–N)");
            assert_eq!(p.click("Enable").0, 1);
            let cfg = p.saved();
            assert_eq!((cfg.ultimate_pa, cfg.endurance_pa, cfg.endurance_cycles), strengths);
            assert_eq!((cfg.surface, cfg.mean_stress), (Some(surface), mean));
            let handbook = handbook_strengths(&preset_material(preset)).unwrap();
            assert!(p.shows(&format!("Filled in for {}: {}.", handbook.alloy, handbook.source)));
            assert!(
                !p.shows_line_starting_with("The study is solved with ") && !p.shows_line_starting_with("Use Values for ") && p.drafts.is_empty()
            );
            assert!(p.shows_line_starting_with(USED) && !p.shows_line_starting_with("The surface is not chosen"));
            p.undo();
            assert!(p.study().fatigue.is_none() && p.drafts.is_empty());
        }

        // The material changes under the strengths.
        let mut p = FatiguePanel::without();
        p.click("Fatigue (S–N)");
        p.click("Enable");
        p.session.execute("sim.study.update", &json!({"id": "fat", "material": preset_material(1), "use_cad_material": false})).unwrap();
        assert!(p.shows("The study is solved with Aluminum 6061-T6. Enter its own strengths."));
        assert_eq!(p.click(USE_KNOWN).0, 1);
        assert_eq!((p.saved().ultimate_pa, p.saved().endurance_cycles), (310e6, 5e8));
        assert_eq!(p.saved().surface, Some(Surface::Machined), "the surface comes with the strengths");
        assert!(p.shows_line_starting_with(SOURCE) && !p.shows("The study is solved with Aluminum 6061-T6. Enter its own strengths."));
        // Typing over one ends the source and keeps the surface.
        assert_eq!(p.enter("82", 0, "80").0, 1);
        assert!(!p.shows_line_starting_with(SOURCE) && p.shows_line_starting_with(USED) && p.saved().surface == Some(Surface::Machined));
        // An older version's guess for this material.
        let guess = json!({"ultimate_pa": 276e6 * 1.4, "endurance_pa": 276e6 * 1.4 * 0.5, "surface": null});
        p.session.execute("sim.study.update", &json!({"id": "fat", "fatigue": guess})).unwrap();
        assert!(
            p.shows("S_ut and S_e are a guess from an older version, not data. Enter handbook or measured values.")
                && !p.shows_line_starting_with(SOURCE)
        );
        assert_eq!(p.click(USE_KNOWN).0, 1);
        assert!(
            p.shows_line_starting_with(SOURCE)
                && !p.shows("S_ut and S_e are a guess from an older version, not data. Enter handbook or measured values.")
        );
        // The cycles S_e holds for can be typed.
        assert_eq!(p.enter("5e8", 0, "1e8").0, 1);
        assert_eq!(p.saved().endurance_cycles, 1e8);
    }

    /// The surface is one click and one step to undo. A study stored without one warns until it is chosen, and a measured
    /// curve is not lowered.
    #[test]
    fn the_surface_is_chosen_in_the_panel() {
        const UNSAID: &str = "The surface is not chosen, so S_e is used as entered. Machined would give 157 MPa, hot-rolled 133 MPa.";
        const USED: &str = "S_e used: ";
        const CURVE: &str = "The measured curve already includes the specimen finish. No extra surface correction applies.";
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "surface": null}));
        assert!(p.saved().surface.is_none() && p.shows(UNSAID) && !p.shows_line_starting_with(USED));
        for (label, surface, share) in [
            ("Hot-rolled", FatigueSurface::HotRolled, 0.781),
            ("Forged", FatigueSurface::Forged, 0.701),
            ("Machined or cold-drawn", FatigueSurface::Machined, 0.922),
            ("Ground", FatigueSurface::Ground, 0.949),
        ] {
            assert_eq!(p.click(label).0, 1);
            let cfg = p.saved();
            assert_eq!((cfg.surface, cfg.endurance_pa), (Some(surface), 170e6), "S_e stays as entered");
            assert!((used_endurance_pa(&cfg) / 170e6 - share).abs() < 1e-3);
            let strength = 170.0 * share;
            assert!(p.shows(&format!("S_e used: {strength:.0} MPa ({share:.2} of 170 MPa).")) && !p.shows(UNSAID));
        }
        assert_eq!(p.click("Ground").0, 0, "it is chosen already");
        p.undo();
        assert_eq!(p.saved().surface, Some(FatigueSurface::Machined), "one step");
        assert_eq!(p.click("Polished, or already in S_e").0, 1);
        assert!(!p.shows_line_starting_with(USED) && !p.shows(UNSAID) && used_endurance_pa(&p.saved()) == 170e6);

        let curve = json!([{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 170e6}]);
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "surface": "hot_rolled", "sn_curve": curve}));
        assert!(p.shows(CURVE) && !p.shows_line_starting_with(USED) && used_endurance_pa(&p.saved()) == 170e6);
    }

    /// Where more than one thing makes stress, each has a tick for staying constant. One of them must go on changing.
    #[test]
    fn the_loads_that_stay_constant_are_ticked_in_the_panel() {
        const UNSAID: &str = "Select the loads that stay constant or choose Cycle all. Cycling all loads can overestimate life.";
        const CYCLE_ALL: &str = "Cycle all";
        let load = |name: &str| json!({"kind": "force_on_faces", "name": name, "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]});
        let set = |p: &mut FatiguePanel, params: Value| {
            let mut params = params;
            params["id"] = json!("fat");
            p.session.execute("sim.study.update", &params).unwrap();
        };
        let constant = |p: &FatiguePanel| p.saved().constant.map(|c| c.loads);
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "surface": "machined"}));
        set(&mut p, json!({"loads": [load("Pull")]}));
        assert!(!p.shows(CYCLE_ALL) && !p.shows(UNSAID), "one load alone rises and falls");
        assert!(p.shows("None"), "the mean stress correction has its own None option");
        set(&mut p, json!({"loads": [load("Pull"), load("Weight")]}));
        assert!(p.shows(CYCLE_ALL) && p.shows("Pull") && p.shows("Weight") && p.shows(UNSAID));

        assert_eq!(p.click("Weight").0, 1);
        assert!(constant(&p) == Some(vec!["Weight".to_owned()]) && !p.shows(UNSAID));
        assert_eq!(p.click("Pull").0, 0, "nothing would change any more");
        p.undo();
        assert!(constant(&p).is_none() && p.shows(UNSAID), "one step");
        let mean = p.saved().mean_stress;
        assert_eq!(p.click(CYCLE_ALL).0, 1);
        assert_eq!(p.saved().mean_stress, mean);
        assert!(constant(&p) == Some(Vec::new()) && !p.shows(UNSAID));
        p.click("Weight");
        assert_eq!(p.click("Weight").0, 1);
        assert_eq!(constant(&p), Some(Vec::new()), "ticked off again: none stays constant");

        // The choice follows a new name, and a study whose stresses do not add up has none.
        p.click("Weight");
        set(&mut p, json!({"loads": [load("Pull"), load("Dead load")]}));
        assert_eq!(constant(&p), Some(vec!["Dead load".to_owned()]));
        let before = p.saved();
        p.session.execute("sim.study.update", &kind_switch_params(&p.study(), StudyKind::Nonlinear)).unwrap();
        assert_eq!(p.saved(), WireFatigueConfig { constant: None, ..before });
        assert!(!p.shows(CYCLE_ALL) && !p.shows(UNSAID));

        // Two loads of one name cannot be told apart.
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "surface": "machined"}));
        set(&mut p, json!({"loads": [load("Pull"), load("Pull")]}));
        assert_eq!(p.click("Pull").0, 0);

        // A moved support and a temperature change make stress too.
        let jack = json!({"kind": "displacement", "name": "Jack", "face_names": ["F1:+x"], "values_m": [0.001, null, null]});
        set(&mut p, json!({"loads": [], "constraints": [named_bc(0, "F1:-x"), jack], "analysis": {"kind": "thermal_stress"}}));
        assert_eq!(p.click("Jack (movement)").0, 1);
        assert_eq!(p.saved().constant.unwrap().supports, ["Jack"]);
        assert_eq!(p.click("Temperature change").0, 0, "the last one goes on changing");
        p.click(CYCLE_ALL);
        assert_eq!(p.click("Temperature change").0, 1);
        assert!(p.saved().constant.unwrap().temperature);
    }

    /// Without strengths on record nothing is guessed: the panel asks for both, the study has no fatigue
    /// evaluation until they are typed, and then gets them in one step.
    #[test]
    fn a_material_without_strengths_on_record_waits_for_typed_ones() {
        const ASKS: &str = "Not evaluated yet. No fatigue strengths are on record for ABS Plastic. Enter S_ut and the smaller S_e of \
            your material.";
        let abs = |p: &mut FatiguePanel| {
            p.session.execute("sim.study.update", &json!({"id": "fat", "material": preset_material(3), "use_cad_material": false})).unwrap();
        };
        let mut p = FatiguePanel::without();
        abs(&mut p);
        let before = p.study();
        p.click("Fatigue (S–N)");
        assert_eq!(p.click("Enable").0, 0);
        assert!(p.shows(ASKS) && p.shows("S_ut:") && p.shows("S_e:") && !p.shows("Load ratio:"));
        assert_eq!(p.study(), before, "nothing reaches the study yet");
        // A larger S_e than S_ut keeps waiting, as typed.
        assert_eq!(p.enter("—", 1, "12").0, 0);
        assert_eq!(p.enter("—", 0, "8").0, 0);
        assert!(p.shows(ASKS) && p.shows("12") && p.study() == before);
        assert_eq!(p.enter("8", 0, "40").0, 1);
        let cfg = p.saved();
        assert_eq!((cfg.ultimate_pa, cfg.endurance_pa, cfg.endurance_cycles, cfg.load_ratio), (40e6, 12e6, 1e6, -1.0));
        assert_eq!(cfg.surface, Some(FatigueSurface::Machined), "tables hold polished bars, and few parts are polished");
        assert!(!p.shows(ASKS) && !p.shows_line_starting_with("Filled in for ") && p.drafts.is_empty());
        p.undo();
        assert_eq!(p.study(), before, "one step");
        assert!(!p.shows(ASKS) && p.drafts.is_empty(), "an undo does not bring the question back");

        // Switching it off again ends the wait, and so does a material with strengths on record.
        assert_eq!(p.click("Enable").0, 0);
        assert!(p.shows(ASKS));
        assert_eq!(p.click("Enable").0, 0);
        assert!(!p.shows(ASKS) && p.drafts.is_empty());
        p.click("Enable");
        p.session.execute("sim.study.update", &json!({"id": "fat", "material": preset_material(1)})).unwrap();
        assert!(!p.shows(ASKS) && p.drafts.is_empty() && p.study().fatigue.is_none());

        // One pair of strengths cannot be on record for two materials.
        let two = [("A".to_owned(), preset_material(0)), ("B".to_owned(), preset_material(1))];
        assert_eq!(default_fatigue(&two), None);
        let (_, texts) = body_frame(|ui, _| {
            show_new_fatigue(&mut DragDrafts::new(), "fat", blank_fatigue(), &two, ui);
        });
        assert!(
            texts.iter().any(|t| t
                == "Not evaluated yet. The bodies are of different materials (Aluminum 6061-T6, Structural Steel), and one \
                    pair of strengths serves them all. Enter S_ut and the smaller S_e."),
            "{texts:?}"
        );
    }

    #[test]
    fn a_measured_curve_and_its_scatter_are_entered_in_the_panel() {
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 500e6, "endurance_pa": 100e6}));
        let pending = |texts: &[String]| {
            texts.iter().any(|t| {
                t == "The last complete curve stays active. Enter at least two points between S_e and S_ut with more cycles at \
                    each lower stress amplitude."
            })
        };
        let points = |curve: &[WireSnPoint]| curve.iter().map(|p| (p.cycles, p.amplitude_pa)).collect::<Vec<_>>();

        // New rows start empty and nothing reaches the study until two of them form a curve. The
        // rows may be typed in any order.
        for _ in 0..2 {
            let (sent, texts) = p.click("Add Point");
            assert!(sent == 0 && pending(&texts), "{texts:?}");
        }
        for text in ["2e6", "150", "1e4"] {
            // A field reads `0` only while it is empty, so the next empty one is always the first.
            let (sent, texts) = p.enter("0", 0, text);
            assert!(sent == 0 && pending(&texts), "{text}: {texts:?}");
        }
        assert!(p.saved().sn_curve.is_empty(), "an unfinished curve stays out of the study");
        assert_eq!(p.drafts["fat"].points.as_deref().map(points), Some(vec![(2e6, 150e6), (1e4, 0.0)]));
        // Another setting does not end the draft.
        let (sent, texts) = p.click("Steel");
        assert!(sent == 1 && pending(&texts), "{texts:?}");
        let (sent, texts) = p.enter("0", 0, "400");
        assert!(sent == 1 && !pending(&texts) && p.drafts.is_empty(), "{texts:?}");
        let cfg = p.saved();
        assert_eq!(points(&cfg.sn_curve), [(1e4, 400e6), (2e6, 150e6)], "sorted by life");
        assert_eq!(cfg.notch_material, Some(WireNotchMaterial::Steel));

        // A point above its neighbour waits with a warning, and the study keeps its curve.
        let (sent, texts) = p.enter("150", 0, "450");
        assert!(sent == 0 && pending(&texts), "{texts:?}");
        assert_eq!(p.saved().sn_curve, cfg.sn_curve);
        // Taking a row away leaves one point, which is no curve either; removing the curve is explicit.
        let (sent, texts) = p.click("×");
        assert!(sent == 0 && pending(&texts), "{texts:?}");
        assert_eq!((p.drafts["fat"].points.as_ref().map(Vec::len), p.saved().sn_curve.len()), (Some(1), 2));
        let (sent, texts) = p.click("Remove");
        assert!(sent == 1 && texts.iter().any(|t| t == "S–N curve: assumed from S_ut and S_e"), "{texts:?}");
        assert!(p.saved().sn_curve.is_empty() && p.drafts.is_empty());

        // The load ratio and the mean-stress correction do not answer to each other's clicks.
        for (label, ratio, model) in [
            ("R = 0", 0.0, WireMeanStressCorrection::Goodman),
            ("SWT", 0.0, WireMeanStressCorrection::SmithWatsonTopper),
            ("R = -1", -1.0, WireMeanStressCorrection::SmithWatsonTopper),
        ] {
            p.click(label);
            assert_eq!((p.saved().load_ratio, p.saved().mean_stress), (ratio, model), "{label}");
        }
    }

    /// The design curve stays off until it is given a usable number of tests, and says so.
    #[test]
    fn the_design_curve_asks_for_its_number_of_tests() {
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 400e6}, {"cycles": 2e6, "amplitude_pa": 150e6}]);
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 500e6, "endurance_pa": 100e6, "sn_curve": curve}));
        const PENDING: &str = "The previous settings stay active. Enter the number of failed specimens used to obtain the curve and \
            scatter, at least 5.";
        assert!(!p.shows(PENDING));
        assert_eq!(p.click("Design curve").0, 0);
        assert!(p.shows(PENDING));
        // Settings typed meanwhile are kept, and too few tests stay in the field with the reason.
        assert_eq!(p.enter("0.360", 0, "0.2").0, 0);
        assert_eq!(p.enter("—", 0, "3").0, 0);
        assert!(p.shows(PENDING) && p.shows("3") && p.saved().scatter.is_none());
        assert_eq!(p.enter("3", 0, "12").0, 1);
        let used = WireFatigueScatter { log_life_sd: 0.2, survival_percent: 97.7, tests: Some(12) };
        assert!(p.saved().scatter == Some(used) && !p.shows(PENDING) && p.drafts.is_empty());
        // Too few tests on a design curve in use: it keeps its last ones.
        assert_eq!(p.enter("12", 0, "2").0, 0);
        assert!(p.shows(PENDING) && p.saved().scatter == Some(used));
        p.click("Design curve");
        assert!(p.saved().scatter.is_none() && !p.shows(PENDING));

        // One saved without a number of tests stays in use, with a warning.
        let untested = WireFatigueScatter { tests: None, ..used };
        p.session.execute("sim.study.update", &json!({"id": "fat", "fatigue": WireFatigueConfig { scatter: Some(untested), ..p.saved() }})).unwrap();
        assert!(p.shows(
            "Enter the number of specimens that failed. Without a count the design curve ignores uncertainty from \
                sample size."
        ));
        assert_eq!(p.enter("0.200", 0, "0.25").0, 1);
        assert_eq!(p.saved().scatter, Some(WireFatigueScatter { log_life_sd: 0.25, ..untested }));
        // On an assumed curve the panel says that the share of surviving parts does not hold.
        assert!(!p.shows("The S–N curve is assumed, so this share of surviving parts does not hold. Enter a measured curve."));
        p.click("Remove");
        assert!(
            p.saved().sn_curve.is_empty()
                && p.shows("The S–N curve is assumed, so this share of surviving parts does not hold. Enter a measured curve.")
        );
    }

    /// Without its measured curve a design curve needs `S_e` below 0.9 `S_ut`: Remove says so and works
    /// as soon as the design curve is off.
    #[test]
    fn removing_a_curve_the_design_curve_needs_says_why_it_stays() {
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 490e6}, {"cycles": 2e6, "amplitude_pa": 470e6}]);
        let scatter = json!({"log_life_sd": 0.2, "survival_percent": 97.7, "tests": 12});
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 500e6, "endurance_pa": 460e6, "sn_curve": curve, "scatter": scatter}));
        assert_eq!(p.click("Remove").0, 0);
        assert!(
            p.shows("The current curve stays active. To remove it, lower S_e below 90% of S_ut or turn off the design curve.")
                && p.saved().sn_curve.len() == 2
        );
        assert_eq!(p.click("Design curve").0, 1);
        assert!(
            p.saved().sn_curve.is_empty()
                && p.saved().scatter.is_none()
                && !p.shows("The current curve stays active. To remove it, lower S_e below 90% of S_ut or turn off the design curve.")
        );
    }

    /// A draft belongs to the settings it was typed for: an undo ends it, so it never writes itself into
    /// the study later and takes the redo away.
    #[test]
    fn an_undo_or_a_deleted_study_ends_the_fatigue_draft() {
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 400e6}, {"cycles": 2e6, "amplitude_pa": 150e6}]);
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 500e6, "endurance_pa": 100e6, "sn_curve": curve}));
        assert_eq!(p.enter("500", 0, "420").0, 1);
        // 450 MPa is too much for S_ut = 420 MPa, and would be a curve again for 500 MPa.
        assert_eq!(p.enter("400", 0, "450").0, 0);
        assert!(p.shows(
            "The last complete curve stays active. Enter at least two points between S_e and S_ut with more cycles at \
                each lower stress amplitude."
        ));
        p.undo();
        assert_eq!(p.frame(Vec::new()).0 + p.frame(Vec::new()).0, 0, "the draft wrote itself");
        assert!(p.drafts.is_empty() && p.saved().ultimate_pa == 500e6 && p.saved().sn_curve[0].amplitude_pa == 400e6);
        p.session.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(p.saved().ultimate_pa, 420e6);

        p.click("Add Point");
        assert!(!p.drafts.is_empty());
        let mut st = State { open: true, fatigue_drafts: std::mem::take(&mut p.drafts), ..Default::default() };
        p.session.execute("sim.study.delete", &json!({"id": "fat"})).unwrap();
        frame(&mut st, &p.session);
        assert!(st.fatigue_drafts.is_empty());
    }

    /// Clicking into a field and out again changes nothing, also where the field shows fewer digits.
    #[test]
    fn looking_at_a_fatigue_field_does_not_round_it() {
        let curve = json!([{"cycles": 13_123.4, "amplitude_pa": 328_321_428.57}, {"cycles": 1_234_567.0, "amplitude_pa": 165_474_123.4}]);
        let scatter = json!({"log_life_sd": 0.358_71, "survival_percent": 97.7249, "tests": 9});
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 568_817_475.1, "endurance_pa": 165_474_100.0, "sn_curve": curve,
            "scatter": scatter, "load_ratio": 0.123_45, "design_cycles": 1_234_567.0}));
        let before = p.saved();
        for label in ["1.234567e6", "13123.4", "328.321", "165.474", "568.8", "165.5", "0.359", "97.72", "9", "0.12", "1.23e6"] {
            let (_, texts) = p.frame(Vec::new());
            assert!(texts.iter().any(|(t, _)| t.trim() == label), "no `{label}`: {texts:?}");
            let sent = p.click(label).0 + p.click_at(pos2(1300.0, 850.0));
            assert_eq!((sent, p.saved()), (0, before.clone()), "{label}");
        }
        // `S_ut` just above the first point: the field shows less than its own lower limit.
        let steep = json!([{"cycles": 1e4, "amplitude_pa": 568_811_000.0}, {"cycles": 2e6, "amplitude_pa": 150e6}]);
        let mut p = FatiguePanel::new(json!({"ultimate_pa": 568_817_475.1, "endurance_pa": 100e6, "sn_curve": steep}));
        assert_eq!(p.click("568.8").0 + p.click_at(pos2(1300.0, 850.0)), 0);
        assert_eq!([1300.0, 5_886_800.0, 1e4, 1e6, 0.0].map(fmt_cycles_exact), ["1300", "5.8868e6", "10000", "1e6", "0"]);
    }

    #[test]
    fn fatigue_results_card_shows_life_damage_and_safety_factor() {
        let mut f = WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: WireMeanStressCorrection::Goodman,
            min_life_cycles: 2.5e5,
            max_damage: 4.0,
            min_fatigue_sf: 0.8,
            design_cycles: 1e6,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.65),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        };
        let lines = fatigue_result_lines(&f);
        assert_eq!(
            lines,
            [
                ("Min Life: 2.50e5 cycles".to_owned(), true),
                ("Max Damage: 4.00".to_owned(), true),
                ("Min Design-Life SF (at 1.00e6 cycles): 0.800".to_owned(), true),
                ("Endurance Limit SF (∞ life): 0.650".to_owned(), false),
            ]
        );
        let mut sensitive = f.clone();
        sensitive.governing = Some(fx_fea_types::WireFatigueGoverning {
            position_m: [0.0; 3],
            amplitude_pa: 250e6,
            mean_pa: 0.0,
            mean_trace_pa: 0.0,
            equivalent_pa: 250e6,
            life_at_110_percent_cycles: 8.0e4,
            unaveraged_life_cycles: None,
            yield_relaxed_life_cycles: None,
        });
        assert_eq!(fatigue_result_lines(&sensitive)[4], ("With 10% more stress: 8.00e4 cycles".to_owned(), false));
        // With a design curve the median life follows the shortest one; the notch estimate is last
        // and never a verdict.
        sensitive.median_life_cycles = Some(9e5);
        sensitive.notch_estimate = Some(fx_fea_types::WireFatigueNotchEstimate {
            life_cycles: 1e9,
            safety_factor: 1.1,
            position_m: [0.0; 3],
            stress_factor: 0.9,
            notch_radius_m: Some(1e-3),
        });
        let design = fatigue_result_lines(&sensitive);
        assert_eq!(design[0], ("Shortest life on the design curve: 2.50e5 cycles".to_owned(), true));
        assert_eq!(design[1], ("Shortest life on the median curve: 9.00e5 cycles".to_owned(), false));
        assert_eq!(design[6], ("With an allowance for small notches: Infinite (≥10⁹). An estimate, not a safe life.".to_owned(), false));
        assert_eq!(design.len(), 7);
        let (actions, texts) = body_frame(|ui, _| show_fatigue_results(ui, &f, &[], Color32::WHITE));
        assert!(actions.is_empty());
        for needle in [
            "Fatigue (S–N)",
            "Min Life: 2.50e5 cycles",
            "Max Damage: 4.00",
            "Min Design-Life SF (at 1.00e6 cycles): 0.800",
            "Endurance Limit SF (∞ life): 0.650",
        ] {
            assert!(texts.iter().any(|t| t == needle), "lacks `{needle}`: {texts:?}");
        }
        // Finite life that passes design life (149k cycles vs 10k target) shows passing design-life
        // SF and separate endurance limit SF without falsely warning on design life.
        let finite_pass = WireFatigueSummary {
            min_life_cycles: 1.49e5,
            max_damage: 0.067,
            min_fatigue_sf: 1.25,
            design_cycles: 1e4,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.8),
            ..f.clone()
        };
        let pass_lines = fatigue_result_lines(&finite_pass);
        assert!(pass_lines.iter().all(|(_, warn)| !warn), "passing finite design life must not warn: {pass_lines:?}");
        assert_eq!(pass_lines[2].0, "Min Design-Life SF (at 1.00e4 cycles): 1.25");
        assert_eq!(pass_lines[3].0, "Endurance Limit SF (∞ life): 0.800");
        let mut reversed = finite_pass.clone();
        reversed.cycle =
            Some(fx_fea_types::WireFatigueCycle { max_von_mises_pa: 260e6, exceeds_yield: true, reaches_ultimate: false, requires_review: true });
        let lines = fatigue_result_lines(&reversed);
        assert!(
            lines[0].0 == "Cycle peak 260 MPa. Check warnings before using the life estimate." && lines.iter().all(|(_, warn)| *warn),
            "{lines:?}"
        );
        // A part that passes and may be welded says that its life is that of the plain metal. One that fails, or that
        // nobody welds, does not.
        let welds = [WELD_NOTE.to_owned()];
        for (summary, notes, says) in [(&finite_pass, &welds[..], true), (&finite_pass, &[], false), (&f, &welds, false)] {
            let (_, texts) = body_frame(|ui, _| show_fatigue_results(ui, summary, notes, Color32::WHITE));
            assert_eq!(
                texts.iter().any(|t| t
                    == "This is the life of the plain metal. A welded joint needs the curve of its weld class (BS 7608 or IIW) and \
                        usually lasts far less."),
                says,
                "{texts:?}"
            );
        }

        (f.min_life_cycles, f.max_damage, f.min_fatigue_sf, f.infinite_life, f.endurance_safety_factor) = (1e12, 0.0, 2.5, true, None);
        let lines = fatigue_result_lines(&f);
        assert_eq!(lines[0], ("Min Life: Infinite (≥10⁹)".to_owned(), false));
        assert_eq!(lines.len(), 3, "no endurance line when endurance_safety_factor is None");
        assert!(lines.iter().all(|(_, warn)| !warn), "{lines:?}");
        // A finite life at the 10⁹ display cap is not infinite: only the flag says so.
        (f.min_life_cycles, f.infinite_life) = (1e9, false);
        assert_eq!(fatigue_result_lines(&f)[0].0, "Min Life: ≥1.00e9 cycles");
        f.min_life_cycles = f64::NAN;
        assert_eq!(fatigue_result_lines(&f)[0].0, "Min Life: Unknown");

        // A material without an endurance limit: the life is known up to the cycles of its strength, and
        // a longer design life is not shown to be reached.
        (f.min_life_cycles, f.life_beyond_cycles, f.endurance_safety_factor) = (5e8, Some(5e8), Some(1.2));
        let lines = fatigue_result_lines(&f);
        assert_eq!(lines[0], ("Min Life: longer than 5.00e8 cycles".to_owned(), false));
        assert_eq!(lines[3], ("SF against S_e (at 5.00e8 cycles): 1.20".to_owned(), false));
        assert!(lines.iter().all(|(t, _)| !t.contains("nfinite") && !t.contains('∞')), "{lines:?}");
        f.design_cycles = 1e9;
        assert!(fatigue_result_lines(&f)[0].1);
        // The life at 10% more stress is shown only when it ends.
        for (at_110, shown) in [(3e8, true), (5e8, false)] {
            f.governing = Some(fx_fea_types::WireFatigueGoverning { life_at_110_percent_cycles: at_110, ..sensitive.governing.clone().unwrap() });
            assert_eq!(fatigue_result_lines(&f).iter().any(|(t, _)| t == &format!("With 10% more stress: {at_110:.2e} cycles")), shown, "{at_110}");
        }
    }

    // ----- Phase 5D: topology optimization and the design optimizer -----

    #[test]
    fn topology_card_lines_sparkline_scrubber_label_and_settings_fit() {
        let topo = crate::tests_support::sample_topology_summary();
        let lines = topology_result_lines(&topo);
        assert_eq!(lines[0], ("Volume kept: 40.1% (target 40.0%)".to_owned(), false));
        assert_eq!(lines[1], ("Compliance: 2.000e-3 J → 8.000e-4 J (stiffness +150%)".to_owned(), false));
        assert_eq!(lines[2], ("Converged after 3 iterations".to_owned(), false));
        assert_eq!(lines[3], ("Penalty p = 3, filter 2.4 mm".to_owned(), false));
        assert_eq!(lines[4], ("Grey material: 4.0% (crisp edges, β = 64)".to_owned(), false));
        let mut grey = topo.clone();
        grey.grey_measure = Some(0.2);
        assert!(topology_result_lines(&grey)[4].1, "a grey crisp layout warns");
        (grey.grey_measure, grey.projection_beta) = (Some(0.45), None);
        assert_eq!(topology_result_lines(&grey)[4], ("Grey material: 45.0%".to_owned(), false), "crisp edges off: the choice, no warning");
        (grey.grey_measure, grey.projection_beta) = (None, None);
        assert_eq!(topology_result_lines(&grey).len(), 4, "an older result has no grey line");
        let mut stalled = topo.clone();
        stalled.converged = false;
        stalled.volume_fraction_achieved = f64::NAN;
        stalled.filter_radius_m = 0.0;
        stalled.compliance_final_j = 0.0;
        let lines = topology_result_lines(&stalled);
        assert!(lines[0].1 && lines[0].0.contains('—'), "{lines:?}");
        assert_eq!(lines[1].0, "Compliance: 2.000e-3 J → 0.000e0 J", "no gain without a positive compliance");
        assert!(lines[2].1 && lines[2].0.contains("allow more iterations"));
        assert!(lines[3].0.ends_with("filter auto"));
        // At the highest limit there are no more iterations to allow.
        stalled.iterations = fx_engine_fea::MAX_TOPOLOGY_ITERATIONS;
        assert_eq!(topology_result_lines(&stalled)[2], ("Stopped at 100 iterations before settling: judge it by the final shape".to_owned(), true));

        // The final shape's own figures come last; without a shape that holds together, a warning.
        let mut checked = topo.clone();
        checked.compliance_solid_j = Some(0.4e-3);
        checked.final_shape = Some(fx_fea_types::WireTopologyShape { compliance_j: 0.8e-3, max_displacement_m: 1e-4, volume_fraction: 0.4 });
        let lines = topology_result_lines(&checked);
        assert_eq!(
            lines[5..],
            [
                ("Final shape alone: 40.0% of the volume, moves up to 0.1 mm".to_owned(), false),
                ("Final shape: 50.0% of the stiffness of the whole part".to_owned(), false)
            ]
        );
        checked.final_shape = None;
        assert_eq!(topology_result_lines(&checked)[5..], [("The final shape could not be checked: see the warnings".to_owned(), true)]);

        // The sparkline: left to right, the falling compliance downwards, inside the chart.
        let rect = Rect::from_min_size(pos2(0.0, 0.0), SPARKLINE_SIZE);
        let pts = sparkline_points(&topo.compliance_history_j, rect);
        assert_eq!(pts.len(), 3);
        assert!(pts[0].x < pts[1].x && pts[1].x < pts[2].x && pts[0].y < pts[2].y, "{pts:?}");
        assert!(pts.iter().all(|p| rect.contains(*p)));
        assert_eq!(sparkline_points(&[f64::NAN, 1.0], rect).len(), 1);
        assert!(sparkline_points(&[], rect).is_empty());

        assert_eq!(sweep_label(SweepKind::Iteration, 0, 4, Some(0.0)), "Frame 1/4  uniform start");
        assert_eq!(sweep_label(SweepKind::Iteration, 2, 4, Some(5.0)), "Frame 3/4  (iter 5)", "a thinned series reads its label");
        assert_eq!(sweep_label(SweepKind::Iteration, 3, 4, None), "Frame 4/4", "no label: never the frame index as an iteration");
        assert_eq!(solid_threshold_label(0.45), "Solid Threshold (ρ >= 0.45)");
        assert_eq!(solid_threshold_label(f32::NAN), "Solid Threshold (ρ >= 0.45)");

        // Settings: valid values stay, others land in the panel's ranges; radius ≤ 0 is Auto.
        assert_eq!(fit_topology(0.4, 3.0, 0.0, 100, true, None, TopologyEdges::DEFAULT), WireAnalysisType::topology_default());
        assert_eq!(
            fit_topology(0.07, 3.0, -1.0, 80, true, None, TopologyEdges { crisp: false, min_member_thickness_m: -1.0 }),
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.07,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 80,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: false,
                min_member_thickness_m: 0.0,
            }
        );
        assert_eq!(
            fit_topology(f64::NAN, 9.0, 99.0, 0, true, None, TopologyEdges { crisp: true, min_member_thickness_m: 99.0 }),
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 5.0,
                filter_radius_m: fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M,
                max_iterations: 5,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: fx_engine_fea::MAX_TOPOLOGY_FILTER_RADIUS_M,
            }
        );
        assert_eq!(
            fit_topology(0.01, 0.5, f64::INFINITY, 500, true, None, TopologyEdges { crisp: true, min_member_thickness_m: f64::NAN }),
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.1,
                penalty: 1.0,
                filter_radius_m: 0.0,
                max_iterations: fx_engine_fea::MAX_TOPOLOGY_ITERATIONS,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            }
        );
        // Preserve BC/Load Faces and Mirror Symmetry pass through as chosen.
        for (_, axis) in SYMMETRY_CHOICES {
            for keep in [false, true] {
                let WireAnalysisType::TopologyOpt { preserve_bc_regions, symmetry_plane, .. } =
                    fit_topology(0.4, 3.0, 0.0, 25, keep, axis, TopologyEdges::DEFAULT)
                else {
                    panic!("topology")
                };
                assert_eq!((preserve_bc_regions, symmetry_plane), (keep, axis));
            }
        }
        assert_eq!(SYMMETRY_CHOICES.map(|c| c.0), ["None", "X", "Y", "Z"]);
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
        assert_eq!(STUDY_TYPES.get(StudyKind::Topology.index()), Some(&"Topology"));
        assert_eq!(default_study_name(StudyKind::Topology), TOPOLOGY_STUDY_NAME);
    }

    #[test]
    fn topology_study_card_renders_its_settings_and_results_without_actions() {
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({"id": "t", "name": TOPOLOGY_STUDY_NAME, "body": "Bar", "analysis": StudyKind::Topology.default_analysis(),
                "constraints": [named_bc(0, "F1:-x")], "loads": [named_load(0, "F1:+x")]}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert_eq!(StudyKind::of(&study.analysis), StudyKind::Topology);
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| show_topology_settings(&mut drafts, &study, ui, actions));
        assert!(actions.is_empty(), "drawing alone sends nothing");
        for want in ["Keep:", "Penalty p:", "Iterations:", "Auto filter", "40%", "Crisp edges", "Thickness to aim for:"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        let mut st = State { open: true, selected_study_id: Some("t".into()), ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        let mut st = State { open: true, draft_kind: StudyKind::Topology, creating_study: true, ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());

        // Results: the card, sparkline, scrubber and the density legend with its threshold (a
        // screen tall enough that the scrolling card shows the threshold below the type chips).
        let mut st = crate::tests_support::armed_topology_state(&s, "t", "Bar");
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 1000.0));
        // Two frames: the floating card sizes itself on the first and paints on the second.
        let draw = |st: &mut State| {
            let mut actions = Vec::new();
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    actions.extend(show_card(st, &s, ui, screen));
                });
                out.textures_delta.clear();
                texts = painted_texts(&out).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
            }
            (actions, texts)
        };
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty());
        for want in ["Topology Optimization", "Converged after 3 iterations", "Frame 4/4  (iter 3)", "Solid Threshold (ρ >= 0.45)", "Isolate"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(texts.iter().any(|t| t.starts_with("Material Density")), "{texts:?}");
        st.set_active_increment(0);
        st.set_anim_playing(true);
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty() && texts.iter().any(|t| t == "Frame 1/4  uniform start"), "{texts:?}");

        // The STL is cut at the threshold shown (0.45), which is not the one the solver checked the shape at.
        let mut st = crate::tests_support::armed_topology_state(&s, "t", "Bar");
        if let Some(topo) = st.last_result.as_mut().map(std::sync::Arc::make_mut).and_then(|r| r.summary.topology.as_mut()) {
            topo.final_shape = Some(fx_fea_types::WireTopologyShape { compliance_j: 1e-3, max_displacement_m: 1e-5, volume_fraction: 0.4 });
        }
        let warned = |st: &mut State| card_texts(st, &s).1.iter().any(|t| t.contains("this file is cut at 0.45"));
        assert!(warned(&mut st));
        st.iso_clip = false;
        assert!(!warned(&mut st), "the default threshold is the checked one");
    }

    fn optimize_report() -> OptimizeReport {
        let point = |i: u32, len: f64, mass: f64, sf: f64, feasible: bool| {
            let mut p = OptimizePoint::new(i, vec![len], vec![format!("{len} mm")]);
            p.mass_kg = Some(mass);
            p.min_safety_factor = Some(sf);
            p.safety_assessment = Some(SafetyAssessment {
                status: SafetyStatus::Converged,
                reason: "Whole-model stress converged".into(),
                diagnostic_safety_factor: None,
            });
            p.objective_value = Some(mass);
            p.feasible = feasible;
            p.penalty = if feasible { 0.0 } else { 0.5 };
            p
        };
        let mut failed = OptimizePoint::failed(3, vec![60.0], vec!["60 mm".into()], "rebuild failed");
        failed.feasible = false;
        OptimizeReport {
            study_id: "bar".into(),
            study_name: "Bar".into(),
            variables: vec![fx_fea_types::OptimizeVariable { name: "len".into(), min: 50.0, max: 150.0, initial: None }],
            units: vec!["mm".into()],
            objective: OptimizeObjective::MinimizeMass,
            constraints: fx_fea_types::OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() },
            evaluations: vec![point(0, 100.0, 0.08, 3.0, true), point(1, 75.0, 0.06, 2.4, true), point(2, 55.0, 0.044, 1.5, false), failed],
            best_index: Some(1),
            converged: true,
            initial_objective: Some(0.08),
            best_objective: Some(0.06),
            warnings: Vec::new(),
            provisional_feasibility: false,
            valid_evaluations: 3,
            termination_reason: None,
        }
    }

    /// One headless frame of the optimizer card's body on `ctx` with `events`.
    fn optimizer_frame(
        ctx: &egui::Context,
        st: &mut State,
        session: &Session,
        study: &FeaStudy,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, Value)>, OptimizeActions, Vec<(String, Rect)>) {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let mut actions = Vec::new();
        let mut asked = OptimizeActions::default();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ui.set_width(PANEL_WIDTH - 40.0);
            optimizer_body(st, session, study, ui, &mut actions, &mut asked);
        });
        out.textures_delta.clear();
        let texts = painted_texts(&out);
        (actions, asked, texts)
    }

    /// Click the painted text `label` over three frames (move, press, release).
    fn click_text(ctx: &egui::Context, st: &mut State, session: &Session, study: &FeaStudy, label: &str) -> (Vec<(String, Value)>, OptimizeActions) {
        let (_, _, texts) = optimizer_frame(ctx, st, session, study, Vec::new());
        let at = texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("no `{label}` in {texts:?}"));
        let press =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        let _ = optimizer_frame(ctx, st, session, study, vec![egui::Event::PointerMoved(at)]);
        let _ = optimizer_frame(ctx, st, session, study, vec![press(true)]);
        let (actions, asked, _) = optimizer_frame(ctx, st, session, study, vec![press(false)]);
        (actions, asked)
    }

    #[test]
    fn optimizer_card_hints_without_parameters_then_adds_one_and_asks_to_optimize() {
        let (s, study) = sweep_session(false);
        let mut st = State { open: true, ..Default::default() };
        let ctx = egui::Context::default();
        let (actions, asked, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(actions.is_empty() && !asked.run && !asked.cancel);
        assert!(texts.iter().any(|(t, _)| t == OPTIMIZE_NO_PARAMS_HINT), "{texts:?}");
        assert!(!texts.iter().any(|(t, _)| t == "Optimize"));
        // The whole card draws its collapsed header without asking for anything.
        assert!(frame(&mut st, &s).is_empty());

        let (s, study) = sweep_session(true);
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        for want in ["+ Parameter", "Objective", "Min Mass", "Min SF", "Max Disp", "Min Freq", "Max designs (8–40)", "Optimize", "20"] {
            assert!(texts.iter().any(|(t, _)| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(st.optimizer.variables.is_empty());
        let (actions, _) = click_text(&ctx, &mut st, &s, &study, "+ Parameter");
        assert!(actions.is_empty());
        assert_eq!(st.optimizer.variables, vec![fx_fea_types::OptimizeVariable { name: "len".into(), min: 50.0, max: 150.0, initial: None }]);
        let (actions, asked) = click_text(&ctx, &mut st, &s, &study, "Optimize");
        assert!(actions.is_empty() && asked.run && !asked.cancel, "Optimize asks the panel to start the job");
        // A ticked limit shows its value; the request carries it in SI.
        let (_, _) = click_text(&ctx, &mut st, &s, &study, "Max Disp");
        assert_eq!(st.optimizer.max_displacement_mm, Some(crate::DEFAULT_OPTIMIZE_MAX_DISP_MM));
        assert_eq!(st.optimizer.request("bar").constraints.max_displacement_m, Some(1e-3));
        // The engine checks the request before any job starts.
        let request = st.optimizer.request("bar");
        assert!(fx_engine_fea::optimize::check_request(&s.doc, &request).is_ok(), "{:?}", fx_engine_fea::optimize::check_request(&s.doc, &request));
        let mut bad = request.clone();
        bad.variables[0].name = "nope".into();
        assert!(fx_engine_fea::optimize::check_request(&s.doc, &bad).unwrap_err().contains("nope"));
    }

    #[test]
    fn optimizer_report_shows_summary_chart_and_history_and_applies_the_best_design() {
        let report = optimize_report();
        let lines = optimize_summary_lines(&report);
        assert_eq!(lines, vec![("Converged after 4 designs".to_owned(), false), ("Best mass: 60 g (start 80 g) (-25.0%)".to_owned(), false)]);
        let mut worst = report.clone();
        worst.converged = false;
        worst.best_index = Some(2);
        let lines = optimize_summary_lines(&worst);
        assert!(lines[0].1 && lines.last().is_some_and(|(t, warn)| *warn && t.contains("No design met every limit")), "{lines:?}");
        worst.best_index = None;
        assert!(optimize_summary_lines(&worst).last().is_some_and(|(t, _)| t == "No design was solved"));

        let progress = crate::OptimizeProgress { done: 3, total: 20, best_objective: Some(0.0123) };
        assert_eq!(optimize_progress_label(OptimizeObjective::MinimizeMass, &progress), "Eval 3/20 — best mass 12.3 g");
        let none = crate::OptimizeProgress { best_objective: None, ..progress };
        assert_eq!(optimize_progress_label(OptimizeObjective::MaximizeFirstFrequency, &none), "Eval 3/20 — best frequency —");
        assert_eq!(objective_display(OptimizeObjective::MinimizeDisplacement, 2e-3), 2.0);
        assert_eq!(objective_display(OptimizeObjective::MinimizeStress, 5e7), 50.0);
        assert!(OptimizeObjective::ALL.iter().all(|o| !objective_label(*o).is_empty()));

        let best = report.best().unwrap();
        assert_eq!(optimize_apply_actions(&report, best), vec![("parameters.change".to_owned(), json!({"name": "len", "expression": "75 mm"}))]);

        // The chart: a dot per solved design (the failed one has none), lighter mass higher up,
        // and the best so far never falls.
        let rect = Rect::from_min_size(pos2(0.0, 0.0), SWEEP_CHART_SIZE);
        let (designs, best_line) = optimize_chart_points(&report, rect);
        assert_eq!((designs.len(), best_line.len()), (3, 4));
        assert!(designs[0].x < designs[1].x && designs[0].y > designs[1].y && designs[1].y > designs[2].y, "{designs:?}");
        assert!(best_line.windows(2).all(|w| w[1].y <= w[0].y + 1e-3), "{best_line:?}");
        assert!(designs.iter().chain(&best_line).all(|p| rect.contains(*p)));

        // The card: the best design, Apply Optimal, the chart; clicking applies it.
        let (s, study) = sweep_session(true);
        let mut st = State { open: true, optimize_report: Some(report.clone()), ..Default::default() };
        let ctx = egui::Context::default();
        let (actions, asked, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(actions.is_empty() && !asked.run);
        for want in ["Converged after 4 designs", "len = 75 mm", "Apply Optimal", "mass (g)", "4 designs", "History"] {
            assert!(texts.iter().any(|(t, _)| t == want), "`{want}` shows: {texts:?}");
        }
        let (actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert_eq!(actions, vec![("parameters.change".to_owned(), json!({"name": "len", "expression": "75 mm"}))]);

        // Another study's report is not shown; an error is.
        st.optimize_report = Some(OptimizeReport { study_id: "other".into(), ..report });
        st.optimize_error = Some("no study".into());
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(!texts.iter().any(|(t, _)| t == "Apply Optimal") && texts.iter().any(|(t, _)| t == "no study"));
    }

    // ----- Phase 5B: drop test, random vibration, arc-length and bolt preload -----

    #[test]
    fn drop_and_psd_settings_fit_what_the_engine_accepts() {
        let d = WireAnalysisType::drop_test_default();
        let edit = |f: &dyn Fn(&mut DropEdit)| {
            let WireAnalysisType::DropTest {
                drop_height_m,
                initial_velocity_m_s,
                velocity_mode,
                floor_normal,
                floor_offset_m,
                floor_friction,
                duration_s,
                frames,
                nonlinear_geometry,
                ..
            } = d.clone()
            else {
                panic!("drop default")
            };
            let mut e = DropEdit {
                drop_height_m,
                initial_velocity_m_s,
                velocity_mode: WireDropVelocityMode::resolve(velocity_mode, initial_velocity_m_s),
                floor_normal,
                floor_offset_m,
                floor_friction,
                duration_s,
                frames,
                nonlinear_geometry,
            };
            f(&mut e);
            fit_drop(&d, e)
        };
        assert_eq!(edit(&|_| {}), d, "the defaults are kept");
        let wild = edit(&|e| {
            e.drop_height_m = -3.0;
            e.floor_normal = [0.0, 0.0, 0.0];
            e.floor_offset_m = f64::NAN;
            e.floor_friction = 9.0;
            e.duration_s = 1e3;
            e.frames = 500;
        });
        let WireAnalysisType::DropTest { drop_height_m, floor_normal, floor_offset_m, floor_friction, duration_s, frames, dt_scale, .. } = wild
        else {
            panic!("drop")
        };
        // A zero height with no start velocity would not move: the default height comes back.
        assert_eq!((drop_height_m, floor_normal, floor_offset_m), (1.0, [0.0, 0.0, 1.0], fx_fea_types::default_floor_offset_m()));
        assert_eq!((floor_friction, duration_s, frames, dt_scale), (2.0, fx_engine_fea::MAX_DROP_DURATION_S, 60, 0.85));
        let tiny = edit(&|e| {
            e.duration_s = 0.0;
            e.frames = 0;
            e.drop_height_m = 1e9;
        });
        assert!(matches!(tiny, WireAnalysisType::DropTest { duration_s, frames: 2, drop_height_m: MAX_PANEL_DROP_HEIGHT_M, .. } if duration_s > 0.0));
        assert_eq!(floor_normal_preset([0.0, 1.0, 0.0]), Some("+Y"));
        assert_eq!(floor_normal_preset(CUSTOM_FLOOR_NORMAL), None);

        // PSD tables: clamped, sorted, repeated frequencies once; too short or all-zero refused.
        assert_eq!(fit_psd_table(&[[2000.0, 0.01], [20.0, 0.01]]), Some(vec![[20.0, 0.01], [2000.0, 0.01]]));
        assert_eq!(fit_psd_table(&[[20.0, 0.01], [20.0, 0.5], [80.0, -1.0]]), Some(vec![[20.0, 0.01], [80.0, 0.0]]));
        assert_eq!(fit_psd_table(&[[f64::NAN, 0.02], [1e9, 0.02]]), Some(vec![[0.0, 0.02], [MAX_PANEL_PSD_HZ, 0.02]]));
        assert_eq!(fit_psd_table(&[[20.0, 0.01]]), None);
        assert_eq!(fit_psd_table(&[[20.0, 0.0], [40.0, 0.0]]), None);
        assert_eq!(fit_psd_table(&[]), None);
        let long: Vec<[f64; 2]> = (0..300).map(|i| [f64::from(i), 0.01]).collect();
        assert_eq!(fit_psd_table(&long).map(|t| t.len()), Some(fx_engine_fea::PSD_POINTS_RANGE.1));
        assert_eq!(next_psd_row(&[[20.0, 0.01], [2000.0, 0.007]]), [4000.0, 0.007]);
        assert_eq!(next_psd_row(&[]), [100.0, 0.01]);
        assert_eq!(next_psd_row(&[[MAX_PANEL_PSD_HZ, 0.3]]), [MAX_PANEL_PSD_HZ, 0.3]);
        let fallback = crate::DEFAULT_PSD_TABLE;
        let WireAnalysisType::RandomVibration { direction, damping_ratio, psd_table, max_modes, log_log } =
            fit_psd([0.0; 3], 5.0, &[[20.0, 0.0]], false, 500, &fallback)
        else {
            panic!("psd")
        };
        assert_eq!((direction, damping_ratio, psd_table, max_modes, log_log), ([0.0, 0.0, 1.0], MAX_PSD_DAMPING, fallback.to_vec(), 60, false));

        // Every preset is a table the engine takes as it is, ascending, with the RMS its tip says.
        for &(label, tip, table) in PSD_PRESETS {
            assert_eq!(fit_psd_table(table).as_deref(), Some(table), "{label}");
            assert!(tip.contains("g RMS"), "{label}");
        }
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "p", "name": "P", "body": "Bar", "analysis": StudyKind::RandomPsd.default_analysis()})).unwrap();
        for &(_, _, table) in PSD_PRESETS {
            let analysis = fit_psd([1.0, 0.0, 0.0], 0.05, table, true, 30, &fallback);
            s.execute("sim.study.update", &json!({"id": "p", "analysis": analysis})).unwrap();
        }
        s.execute("sim.study.create", &json!({"id": "d", "name": "D", "body": "Bar", "analysis": StudyKind::DropTest.default_analysis()})).unwrap();
        for analysis in [wild, tiny, edit(&|e| e.floor_normal = CUSTOM_FLOOR_NORMAL)] {
            s.execute("sim.study.update", &json!({"id": "d", "analysis": analysis})).unwrap();
        }
    }

    #[test]
    fn arc_length_and_bolt_preload_settings_edit_the_nonlinear_study() {
        assert_eq!(fit_arc_max_load_factor(250.0), fx_engine_fea::MAX_ARC_LOAD_FACTOR);
        assert_eq!(fit_arc_max_load_factor(0.0), MIN_ARC_LOAD_FACTOR);
        assert_eq!(fit_arc_max_load_factor(f64::NAN), 1.0);
        assert_eq!(fit_arc_max_load_factor(2.5), 2.5);
        let mut preload = vec!["Bolt".to_owned()];
        toggle_preload(&mut preload, "Nut");
        assert_eq!(preload, ["Bolt", "Nut"]);
        toggle_preload(&mut preload, "Bolt");
        assert_eq!(preload, ["Nut"]);

        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({"id": "nl", "name": NONLINEAR_STUDY_NAME, "body": "Bar", "analysis": StudyKind::Nonlinear.default_analysis(),
                "constraints": [named_bc(0, "F1:-x")], "loads": [named_load(0, "F1:+x")]}),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| show_nonlinear_settings(&mut drafts, &study, ui, actions));
        assert!(actions.is_empty(), "drawing alone sends nothing");
        for want in ["Arc-Length (Riks)", "Bolt Preload:", "load0"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Max λ:" || t == "Spherical"), "the Riks options show once it is on: {texts:?}");

        // With arc-length on, its options show and the preload chips stay put (exclusive).
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "arc_length": {"max_load_factor": 3.0}}}))
            .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let (actions, texts) = body_frame(|ui, actions| show_nonlinear_settings(&mut drafts, &study, ui, actions));
        assert!(actions.is_empty());
        for want in ["Cylindrical", "Spherical", "Max λ:"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        // A preload sequence round-trips through the panel's update unchanged.
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "preload_loads": ["load0"]}})).unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let (actions, texts) = body_frame(|ui, actions| show_nonlinear_settings(&mut drafts, &study, ui, actions));
        assert!(actions.is_empty() && texts.iter().any(|t| t.starts_with("Preload loads ramp in")), "{texts:?}");
        let WireAnalysisType::NonlinearStatic { preload_loads, arc_length, .. } = &study.analysis else { panic!("nonlinear") };
        assert_eq!((preload_loads.as_slice(), arc_length), (["load0".to_owned()].as_slice(), &None));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn impact_study_uses_the_existing_cancellable_job_without_supports_or_loads() {
        let mut session = bar_session();
        session
            .execute(
                "sim.study.create",
                &json!({
                    "id": "drop", "name": "Drop", "body": "Bar",
                    "analysis": {"kind": "drop_test"}, "material": preset_material(0)
                }),
            )
            .unwrap();
        let mut st = crate::tests_support::armed_drop_state(&session, "drop", "Bar");
        let study = first_study(&session);
        assert!(study.constraints.is_empty() && study.loads.is_empty());
        let ready = crate::session_readiness(&session, &study).is_ok();
        assert!(ready);
        let mut actions = TrustActions::default();
        let (_, texts) = body_frame(|ui, _| show_trust_section(&st, &study, ready, ui, &mut actions));
        assert!(texts.iter().any(|t| t == "Mesh and time study (9 runs)"), "{texts:?}");
        assert!(!actions.converge);
        crate::converge_selected(&mut st, &session).unwrap();
        assert!(st.is_converging() && st.is_running());
        assert!(crate::cancel(&mut st));
        assert!(!st.is_running() && st.current_convergence().is_none());
    }

    #[test]
    fn impact_card_shows_event_diagnostics_without_body_margins_or_no_contact_verdicts() {
        let session = bar_session();
        let mut st = crate::tests_support::armed_drop_state(&session, "drop", "Bar");
        st.show_overlay = false;
        let done = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap());
        done.summary.body_summaries = vec![fx_fea_types::WireBodySummary {
            id: "Bar".into(),
            node_count: 10,
            element_count: 4,
            max_displacement_m: 0.0004,
            max_von_mises_pa: 125e6,
            min_safety_factor: Some(1.088),
            min_temperature_c: None,
            max_temperature_c: None,
        }];
        let (_, texts) = body_frame(|ui, _| show_results_section(&mut st, None, ui, &mut false));
        assert!(texts.iter().any(|t| t == safety_label(SafetyStatus::Diagnostic)), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("125 MPa")), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "SF" || t == "1.09"));
        let done = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap());
        done.summary.drop_test.as_mut().unwrap().floor_contact_detected = false;
        let (_, texts) = body_frame(|ui, _| show_results_section(&mut st, None, ui, &mut false));
        assert!(texts.iter().any(|t| t == safety_label(SafetyStatus::NoContact)), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("1.088") || t == "1.09" || t == "SF"));
    }

    #[test]
    fn impact_refinement_displays_every_run_and_an_undetermined_threshold() {
        let mut runs = Vec::new();
        for (mesh_label, target_size_m) in [("Coarse", 0.02), ("Medium", 0.01), ("Fine", 0.005)] {
            for (dt_scale, increments) in [(0.8, 200), (0.4, 400), (0.2, 800)] {
                runs.push(fx_fea_types::ImpactRun {
                    mesh_label: mesh_label.into(),
                    target_size_m,
                    element_count: 4,
                    node_count: 10,
                    dt_scale,
                    increments,
                    min_dt_s: 0.002 / increments as f64,
                    duration_s: 0.002,
                    energy_balance_rel: 0.001,
                    peak_von_mises_pa: 125e6,
                    min_safety_factor: Some(1.088),
                    floor_contact_detected: true,
                    peak_contact_force_n: 5000.0,
                    bodies: Vec::new(),
                    solve_hash: format!("{mesh_label}-{dt_scale}"),
                    warnings: Vec::new(),
                });
            }
        }
        let impact = ImpactConvergence {
            runs,
            time_converged: true,
            mesh_converged: false,
            threshold_ambiguous: false,
            time_peak_change_rel: 0.01,
            mesh_peak_change_rel: 0.12,
            safety_factor_range: Some([1.08, 1.10]),
        };
        let (_, texts) = body_frame(|ui, _| show_impact_convergence(ui, &impact));
        assert!(texts.iter().any(|t| t == "Yield threshold undetermined while refinement remains unresolved."), "{texts:?}");
        let expected: Vec<_> = impact.runs.iter().map(|run| format!("{} steps · min Δt {:.3e} s", run.increments, run.min_dt_s)).collect();
        let painted: Vec<_> = texts.into_iter().filter(|t| expected.contains(t)).collect();
        assert_eq!(painted, expected);
    }

    #[test]
    fn drop_and_psd_card_lines_charts_and_labels() {
        let d = crate::tests_support::sample_drop_summary();
        let lines = drop_result_lines(&d);
        let texts: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Peak Stress: 125 MPa at t = 1.5 ms",
                "Peak Decel: 870 g",
                "Peak window-averaged contact force 5400 N",
                "Peak Displacement: 0.4 mm",
                "Energy Balance: 1.2%",
                "Launch speed: 4.43 m/s",
                "Observed impact speed: 4.43 m/s",
                "Simulated: 2 ms in 812 steps",
            ]
        );
        assert!(lines.iter().all(|(_, warn)| !warn));
        // When no floor contact occurs, Launch speed and No floor contact are kept separate.
        let no_contact = fx_fea_types::WireDropSummary {
            launch_speed_m_s: Some(1.0),
            observed_impact_speed_m_s: None,
            floor_contact_detected: false,
            peak_contact_force_n: 0.0,
            ..d.clone()
        };
        let nc_lines = drop_result_lines(&no_contact);
        assert!(nc_lines.iter().any(|(t, w)| t == "Launch speed: 1 m/s" && !*w));
        assert!(nc_lines.iter().any(|(t, w)| t == "Observed impact speed: No floor contact" && *w));
        let drift = fx_fea_types::WireDropSummary { energy_balance_rel: 0.08, ..d.clone() };
        assert!(drop_result_lines(&drift).iter().filter(|(_, warn)| *warn).count() == 2, "the balance and its advice warn");
        let nan = fx_fea_types::WireDropSummary { energy_balance_rel: f64::NAN, peak_deceleration_g: f64::NAN, ..d.clone() };
        let lines = drop_result_lines(&nan);
        assert!(lines.iter().any(|(t, w)| t == "Energy Balance: —" && *w) && lines.iter().any(|(t, _)| t == "Peak Decel: — g"));
        assert_eq!(sweep_label(SweepKind::DropTime, 2, 5, Some(1.0)), "Frame 3/5  t = 1 ms");

        let rect = Rect::from_min_size(pos2(0.0, 0.0), LOAD_CURVE_SIZE);
        let [kinetic, internal, stress] = drop_chart_points(&d.history, rect);
        assert_eq!((kinetic.len(), internal.len(), stress.len()), (5, 5, 5));
        let plot = rect.shrink(LOAD_CURVE_PAD);
        // The largest energy (kinetic at t = 0) and stress (t = 1.5 ms) touch the top.
        assert!((kinetic[0].y - plot.top()).abs() < 1e-3 && (kinetic[0].x - plot.left()).abs() < 1e-3);
        assert!((stress[3].y - plot.top()).abs() < 1e-3 && (stress[0].y - plot.bottom()).abs() < 1e-3);
        assert!(internal.iter().all(|p| p.y >= plot.top() - 1e-3 && p.y <= plot.bottom() + 1e-3));
        let mut gappy = d.history.clone();
        gappy[1].kinetic_energy_j = f64::NAN;
        assert_eq!(drop_chart_points(&gappy, rect)[0].len(), 4);
        assert!(drop_chart_points(&[], rect).iter().all(Vec::is_empty));

        let p = crate::tests_support::sample_psd_summary();
        let lines = psd_result_lines(&p, Some(15.0));
        let texts: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(texts, ["Input RMS: 4.45 g", "Modes Used: 3", "1σ RMS: 0.02 mm, 6 MPa", "3σ Peak: 0.06 mm, 18 MPa", "3σ Safety Factor: 15"]);
        assert!(lines.iter().all(|(_, warn)| !warn));
        assert!(psd_result_lines(&p, Some(0.5)).last().is_some_and(|(t, w)| t == "3σ Safety Factor: 0.5" && *w));
        assert_eq!(psd_result_lines(&p, None).len(), 4, "no yield, no safety factor");
        let none = fx_fea_types::WirePsdSummary { modes_used: 0, ..p.clone() };
        assert!(psd_result_lines(&none, None).last().is_some_and(|(_, w)| *w));

        let rect = Rect::from_min_size(pos2(0.0, 0.0), SPARKLINE_SIZE);
        let bars = modal_rms_bars(&p.modal_rms, rect);
        assert_eq!(bars.len(), 3);
        let plot = rect.shrink(SPARKLINE_PAD);
        assert!((bars[0].top() - plot.top()).abs() < 1e-3 && bars[0].height() > bars[1].height() && bars[1].height() > bars[2].height());
        assert!(bars.windows(2).all(|w| w[0].right() < w[1].left()));
        assert_eq!(modal_rms_bars(&[f64::NAN, -1.0, 0.0], rect).len(), 0);
        assert!(modal_rms_bars(&[], rect).is_empty());
    }

    #[test]
    fn drop_and_psd_study_cards_render_settings_and_results_without_actions() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "d", "name": DROP_TEST_STUDY_NAME, "body": "Bar", "analysis": StudyKind::DropTest.default_analysis()}),
        )
        .unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "p", "name": RANDOM_PSD_STUDY_NAME, "body": "Bar", "analysis": StudyKind::RandomPsd.default_analysis(),
                "constraints": [named_bc(0, "F1:-x")]}),
        )
        .unwrap();
        let studies = fx_engine_fea::load_studies(&s.doc).studies;
        let drop = studies.iter().find(|x| x.id == "d").cloned().unwrap();
        let psd = studies.iter().find(|x| x.id == "p").cloned().unwrap();
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| show_drop_settings(&mut drafts, &s, &drop, ui, actions));
        assert!(actions.is_empty(), "drawing alone sends nothing");
        for want in [
            "Velocity Mode:",
            "Add to drop height",
            "Replace drop height",
            "Drop Height:",
            "Extra Velocity (m/s):",
            "Floor Normal:",
            "+Z",
            "+Y",
            "+X",
            "Custom",
            "Floor Clearance:",
            "Friction μ:",
            "Duration:",
            "Output Frames:",
            "Nonlinear Geometry",
        ] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "X:"), "the custom normal's fields show only for a custom normal");
        let (actions, texts) = body_frame(|ui, actions| show_psd_settings(&mut drafts, &s, &psd, ui, actions));
        assert!(actions.is_empty());
        for want in
            ["Base Direction:", "Damping ζ:", "Max Modes:", "Log-Log", "Linear", "Flat 0.01", "NAVMAT P-9492", "MIL-STD-810", "Hz", "g²/Hz", "+ Row"]
        {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t.starts_with("Needs a support")), "{texts:?}");
        for id in ["d", "p"] {
            let mut st = State { open: true, selected_study_id: Some(id.into()), ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
        }
        for kind in [StudyKind::DropTest, StudyKind::RandomPsd] {
            let mut st = State { open: true, draft_kind: kind, creating_study: true, ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
        }
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
        assert_eq!(STUDY_TYPES.get(StudyKind::DropTest.index()), Some(&"Drop Test"));
        assert_eq!(STUDY_TYPES.get(StudyKind::RandomPsd.index()), Some(&"Random PSD"));

        // Switching a shelled, contact-carrying nonlinear study to a drop test drops both.
        let mut nl = drop.clone();
        nl.analysis = WireAnalysisType::nonlinear_default();
        nl.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let params = kind_switch_params(&nl, StudyKind::DropTest);
        assert_eq!(params["analysis"], json!(WireAnalysisType::drop_test_default()));
        assert_eq!(params["clear_shell"], json!(true));

        // Results: the cards, charts, scrubber and toggle; scrubbing and toggling send nothing.
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let draw = |st: &mut State| {
            let mut actions = Vec::new();
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    actions.extend(show_card(st, &s, ui, screen));
                });
                out.textures_delta.clear();
                texts = painted_texts(&out).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
            }
            (actions, texts)
        };
        let mut st = crate::tests_support::armed_drop_state(&s, "d", "Bar");
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty());
        for want in ["Drop Test", "Peak Decel: 870 g", "Energy Balance: 1.2%", "— Kinetic", "Frame 3/5  t = 1 ms", "Play"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        st.set_active_increment(4);
        st.set_anim_playing(true);
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty() && texts.iter().any(|t| t == "Frame 5/5  t = 2 ms") && texts.iter().any(|t| t == "Pause"), "{texts:?}");

        let mut st = crate::tests_support::armed_psd_state(&s, "p", "Bar");
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty());
        for want in ["Random Vibration (PSD)", "Input RMS: 4.45 g", "Modes Used: 3", "1σ RMS", "3σ Peak"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Play" || t.starts_with("Frame ")), "statistics are not played: {texts:?}");
        st.set_active_increment(fx_fea_types::PSD_FRAME_1SIGMA);
        let (actions, _) = draw(&mut st);
        assert!(actions.is_empty());
        assert_eq!(st.active_increment, Some(0), "drawing keeps the 1σ choice");
    }

    // ----- Phase 5A: CFD airflow and conjugate heat transfer -----

    #[test]
    fn cfd_settings_fit_into_the_engines_ranges_and_fluid_presets_are_recognised() {
        let now = CfdEdit::of(&WireAnalysisType::cfd_default()).unwrap();
        assert!(CfdEdit::of(&WireAnalysisType::Static).is_none());
        assert_eq!(fit_cfd(now.clone()), WireAnalysisType::cfd_default(), "the defaults fit as they are");
        assert_eq!(now.fluid, FLUID_PRESETS[0].2, "a new study flows air");
        assert_eq!(fluid_preset(now.fluid, false), Some("Air 20°C"));
        assert_eq!(fluid_preset(FLUID_PRESETS[1].2, true), Some("Water 20°C"));
        // Conductivity and specific heat count only with thermal coupling.
        let tweaked = [1.204, 1.825e-5, 0.03, 1000.0];
        assert_eq!((fluid_preset(tweaked, false), fluid_preset(tweaked, true)), (Some("Air 20°C"), None));
        assert_eq!(fluid_preset([1.0, 1e-3, 0.1, 2000.0], false), None);

        // Every value the engine would refuse lands in range, and the engine accepts the result.
        let hostile = CfdEdit {
            mode: WireFlowMode::Internal,
            flow_axis: WireFlowAxis::MinusZ,
            inlet_velocity_m_s: 1e9,
            outlet_pressure_pa: f64::NEG_INFINITY,
            fluid: [f64::NAN, -1.0, 0.0, 1e300],
            cell_size_m: -3.0,
            max_steps: 0,
            thermal_coupling: true,
            inlet_temp_c: -1e6,
            solid_heat_power_w: f64::NAN,
            turbulence: true,
            inlet_faces: vec!["F1:-x".into(), " ".into(), "F1:-x".into()],
            outlet_faces: vec!["F1:+x".into(), "F1:-x".into()],
            inlet_face_refs: Vec::new(),
            outlet_face_refs: Vec::new(),
        };
        let fitted = fit_cfd(hostile);
        // Port references are tidied the same way: trimmed, no blanks or repeats, an outlet that
        // is also an inlet dropped; the same face name on another body is another opening.
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let (inlet_refs, outlet_refs) =
            fit_cfd_port_refs(WireFlowMode::Internal, &[r(1, " F1:-x "), r(1, "F1:-x")], &[r(1, "F1:-x"), r(0, "F1:-x"), r(2, " ")]);
        assert_eq!((inlet_refs, outlet_refs), (vec![r(1, "F1:-x")], vec![r(0, "F1:-x")]));
        assert_eq!(fit_cfd_port_refs(WireFlowMode::External, &[r(1, "F1:-x")], &[]), (Vec::new(), Vec::new()));
        // A port bound by references names their faces, even the same name for inlet and outlet.
        let paired = fit_cfd(CfdEdit {
            mode: WireFlowMode::Internal,
            inlet_face_refs: vec![r(0, "F1:-x")],
            outlet_face_refs: vec![r(1, "F1:-x")],
            ..now.clone()
        });
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &paired else { panic!("{paired:?}") };
        assert_eq!((inlet_faces.as_slice(), outlet_faces.as_slice()), (&["F1:-x".to_owned()][..], &["F1:-x".to_owned()][..]));
        let WireAnalysisType::CfdFlow {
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
            ..
        } = fitted
        else {
            panic!("not a CFD analysis: {fitted:?}");
        };
        assert_eq!((mode, flow_axis, thermal_coupling, turbulence), (WireFlowMode::Internal, WireFlowAxis::MinusZ, true, true));
        assert_eq!((inlet_velocity_m_s, outlet_pressure_pa), (fx_engine_fea::MAX_CFD_INLET_VELOCITY_M_S, 0.0));
        assert_eq!([fluid_density_kg_m3, fluid_viscosity_pa_s, fluid_conductivity_w_m_k], [1.204, 1.825e-5, 0.0257], "air for the unusable ones");
        assert_eq!(fluid_specific_heat_j_kg_k, MAX_PANEL_FLUID[3]);
        assert_eq!((cell_size_m, max_steps), (0.0, fx_engine_fea::CFD_STEPS_RANGE.0));
        assert_eq!((inlet_temp_c, solid_heat_power_w), (fx_engine_fea::MIN_TEMPERATURE_C, 0.0));
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &fitted else { panic!("{fitted:?}") };
        assert_eq!((inlet_faces.as_slice(), outlet_faces.as_slice()), (&["F1:-x".to_owned()][..], &["F1:+x".to_owned()][..]), "tidy, disjoint ports");
        let tiny = fit_cfd(CfdEdit { inlet_velocity_m_s: 0.0, cell_size_m: 1e-9, max_steps: u32::MAX, ..now.clone() });
        let WireAnalysisType::CfdFlow { inlet_velocity_m_s, cell_size_m, max_steps, .. } = tiny else { panic!("{tiny:?}") };
        assert_eq!((inlet_velocity_m_s, max_steps), (MIN_PANEL_INLET_VELOCITY_M_S, fx_engine_fea::CFD_STEPS_RANGE.1));
        assert!((cell_size_m - MIN_PANEL_CFD_CELL_MM * 1e-3).abs() < 1e-15);

        // The engine takes every fitted analysis.
        let mut s = bar_session();
        // An external wind tunnel takes no ports (the engine refuses them).
        let external = fit_cfd(CfdEdit { inlet_faces: vec!["F1:-x".into()], outlet_faces: vec!["F1:+x".into()], ..now.clone() });
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &external else { panic!("{external:?}") };
        assert!(inlet_faces.is_empty() && outlet_faces.is_empty());
        for (i, analysis) in [fitted, tiny, external, fit_cfd(now)].into_iter().enumerate() {
            let id = format!("c{i}");
            s.execute("sim.study.create", &json!({"id": id, "name": CFD_STUDY_NAME, "body": "Bar", "analysis": analysis})).unwrap();
        }
        assert_eq!(flow_mode_text(WireFlowMode::External).0, "External Wind Tunnel");
        assert_eq!(flow_mode_text(WireFlowMode::Internal).0, "Internal Duct");
    }

    #[test]
    fn internal_cfd_offers_inlet_and_outlet_face_pickers_the_engine_accepts() {
        let mut s = bar_session();
        let duct = json!({"kind": "cfd_flow", "mode": "internal", "inlet_faces": ["F1:-x"]});
        s.execute("sim.study.create", &json!({"id": "d", "name": "Duct", "body": "Bar", "analysis": duct})).unwrap();
        s.execute("sim.study.create", &json!({"id": "w", "name": "Wind", "body": "Bar", "analysis": WireAnalysisType::cfd_default()})).unwrap();
        let studies = fx_engine_fea::load_studies(&s.doc).studies;
        let duct = studies.iter().find(|x| x.id == "d").cloned().unwrap();
        let wind = studies.iter().find(|x| x.id == "w").cloned().unwrap();
        let picks = Picks { names: vec!["F1:+x".into()], ..Picks::default() };
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &duct, &picks, ui, actions));
        assert!(actions.is_empty(), "drawing alone sends nothing");
        for want in ["Inlet Faces:", "Outlet Faces:", "F1:-x", "Auto", "Use picked faces (1)", "Clear"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        let (_, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &wind, &picks, ui, actions));
        assert!(!texts.iter().any(|t| t == "Inlet Faces:" || t == "Outlet Faces:"), "a wind tunnel takes its ends from the axis");

        // The picked faces as the outlet, fitted, pass the engine; switching to External drops them.
        let mut edit = CfdEdit::of(&duct.analysis).unwrap();
        edit.outlet_faces.clone_from(&picks.names);
        s.execute("sim.study.update", &json!({"id": "d", "analysis": fit_cfd(edit.clone())})).unwrap();
        let after = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|x| x.id == "d").unwrap();
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &after.analysis else { panic!("{:?}", after.analysis) };
        assert_eq!((inlet_faces.as_slice(), outlet_faces.as_slice()), (&["F1:-x".to_owned()][..], &["F1:+x".to_owned()][..]));
        edit.mode = WireFlowMode::External;
        s.execute("sim.study.update", &json!({"id": "d", "analysis": fit_cfd(edit)})).unwrap();
    }

    #[test]
    fn cfd_step_limit_feedback_uses_the_recorded_count_even_without_a_convergence_record() {
        let mut c = crate::tests_support::sample_cfd_summary(false);
        c.steady_converged = false;
        let cap = u64::from(fx_engine_fea::CFD_STEPS_RANGE.1);
        let more = "Increase Max Steps and check the results on a finer grid before using these forces.";
        let at_cap = "The run reached the maximum step count. Check the inlet and outlet boundary conditions and compare forces \
            and pressure drop on a finer grid.";
        for (steps, tip) in [(cap - 1, more), (cap, at_cap), (u64::MAX, at_cap)] {
            c.steps_run = steps;
            assert_eq!(cfd_convergence_tip(&c), tip);
        }
        c.steps_run = cap;
        c.convergence = Some(fx_fea_types::WireCfdConvergence {
            stop_reason: fx_fea_types::WireCfdStopReason::StepLimit,
            tolerance: 1e-3,
            window_steps: 95,
            averaged: true,
            residuals: vec![fx_fea_types::WireCfdResidual { quantity: "drag".into(), value: 0.017, window_steps: None }],
        });
        assert_eq!(cfd_convergence_tip(&c), at_cap);
        let lines = cfd_result_lines(&c);
        assert_eq!(lines[0], (format!("Time averages did not converge in {cap} steps"), true));
        assert_eq!(lines[1], ("Largest Residual: 1.7e-2 in the time-averaged drag (tolerance 1e-3)".to_owned(), true));
        c.steady_converged = true;
        c.convergence.as_mut().unwrap().stop_reason = fx_fea_types::WireCfdStopReason::Steady;
        c.convergence.as_mut().unwrap().residuals[0].value = 0.0001;
        assert_eq!(cfd_convergence_tip(&c), "Time averages met the tolerance. The wake may still fluctuate.");
        c.convergence = None;
        assert_eq!(cfd_convergence_tip(&c), "The monitored quantities met the convergence tolerance.");
    }

    #[test]
    fn cfd_card_lines_show_forces_flow_grid_and_temperatures() {
        let c = crate::tests_support::sample_cfd_summary(true);
        let lines = cfd_result_lines(&c);
        let texts: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Converged after 940 steps",
                "Drag F_D: 0.0123 N",
                "Transverse force magnitude 4.000e-4 N",
                "Force (X, Y, Z) (0.0123, -4.000e-4, 0) N",
                "Pressure Drop ΔP: 0.71 Pa",
                "Max Speed: 1.42 m/s",
                "Reynolds Re: 660",
                "Grid: 60 × 24 × 24 cells (5 mm, 33900 in the fluid)",
                "Subgrid model use unrecorded",
                "Fluid and solid 20 – 46 °C",
                "Max Solid T: 46 °C",
            ]
        );
        assert!(lines.iter().all(|(_, warn)| !warn));
        assert_eq!(cfd_steady_badge(&c), ("Converged", false), "an older record did not say how it converged");
        // A raised fluid conductivity makes the part temperature indicative only, as a warning.
        let tiny = fx_fea_types::WireCfdSummary { drag_force_n: 4.34547555e-6, ..c.clone() };
        assert_eq!(cfd_result_lines(&tiny)[1].0, "Drag F_D: 4.345e-6 N");
        let raised = fx_fea_types::WireCfdSummary { fluid_conductivity_factor: Some(31.5), ..c.clone() };
        let last = cfd_result_lines(&raised).last().cloned();
        assert_eq!(
            last,
            Some((
                "Max Solid T: 46 °C (indicative only: the grid needed the fluid's conductivity raised 31.5×, so the part runs cooler than it would)"
                    .to_owned(),
                true
            ))
        );
        // Without conjugate heat transfer: no temperatures; an unsteady flow warns; NaN reads as a dash.
        let cold = crate::tests_support::sample_cfd_summary(false);
        assert_eq!(cfd_result_lines(&cold).len(), 9);
        let unsteady = fx_fea_types::WireCfdSummary { steady_converged: false, drag_force_n: f64::NAN, ..cold };
        assert_eq!(cfd_steady_badge(&unsteady), ("Not converged", true));
        let lines = cfd_result_lines(&unsteady);
        assert_eq!(lines.first(), Some(&("Stopped after 940 steps without converging".to_owned(), true)));
        assert!(lines.iter().any(|(t, _)| t == "Drag F_D: — N"));
        assert_eq!(lines.len(), 9, "an older worker reports no residuals, so no residual line");

        // The worker's convergence record adds the residual furthest from settling, a warning
        // while the flow has not settled.
        let record = |stop_reason, averaged| fx_fea_types::WireCfdConvergence {
            stop_reason,
            tolerance: 1e-3,
            window_steps: 408,
            averaged,
            residuals: vec![
                fx_fea_types::WireCfdResidual { quantity: "velocity".into(), value: 2.6e-3, window_steps: None },
                fx_fea_types::WireCfdResidual { quantity: "temperature".into(), value: 1.7e-2, window_steps: None },
                fx_fea_types::WireCfdResidual { quantity: "drag".into(), value: 9.0e-3, window_steps: None },
            ],
        };
        let stopped = fx_fea_types::WireCfdSummary { convergence: Some(record(fx_fea_types::WireCfdStopReason::StepLimit, true)), ..unsteady };
        let lines = cfd_result_lines(&stopped);
        assert_eq!(lines[0], ("Time averages did not converge in 940 steps".to_owned(), true));
        let means = fx_fea_types::WireCfdSummary {
            steady_converged: true,
            convergence: Some(record(fx_fea_types::WireCfdStopReason::Steady, true)),
            smagorinsky_enabled: Some(true),
            ..stopped.clone()
        };
        assert_eq!(cfd_steady_badge(&means), ("Mean converged", false));
        let means = cfd_result_lines(&means);
        assert_eq!(means[0], ("Time averages converged after 940 steps".to_owned(), false));
        assert!(means.iter().any(|(text, warn)| text == "Subgrid model used — Smagorinsky (LES)" && !warn));
        assert_eq!(lines.get(1), Some(&("Largest Residual: 1.7e-2 in the time-averaged temperature (tolerance 1e-3)".to_owned(), true)));
        assert!(lines.iter().all(|(text, _)| !text.starts_with("Each comparison interval spans ")));
        let mut ringing = stopped.clone();
        let r = ringing.convergence.as_mut().unwrap();
        r.window_steps = 250;
        r.residuals = vec![
            fx_fea_types::WireCfdResidual { quantity: "velocity".into(), value: 0.0005, window_steps: None },
            fx_fea_types::WireCfdResidual { quantity: "total force vector".into(), value: 0.002, window_steps: Some(750) },
        ];
        assert_eq!(r.force_interval_override(), Some(750));
        assert!(
            cfd_result_lines(&ringing).iter().any(|(text, _)| text == "Each comparison interval spans 750 steps for force and 250 for velocity.")
        );
        let mut settled = fx_fea_types::WireCfdSummary {
            steady_converged: true,
            convergence: Some(record(fx_fea_types::WireCfdStopReason::Steady, false)),
            smagorinsky_enabled: Some(false),
            ..stopped
        };
        if let Some(r) = settled.convergence.as_mut() {
            r.residuals = vec![fx_fea_types::WireCfdResidual { quantity: "wall force".into(), value: 4.4e-4, window_steps: None }];
        }
        let lines = cfd_result_lines(&settled);
        assert_eq!(lines.get(1), Some(&("Largest Residual: 4.4e-4 in the wall force (tolerance 1e-3)".to_owned(), false)));
        assert_eq!(cfd_steady_badge(&settled), ("Steady", false));
        assert!(lines.iter().any(|(text, warn)| text == "No subgrid model used" && !warn));
        // A residual that is not a number reads as a dash, never "NaN".
        if let Some(r) = settled.convergence.as_mut() {
            r.residuals = vec![fx_fea_types::WireCfdResidual { quantity: "drag".into(), value: f64::NAN, window_steps: None }];
        }
        assert_eq!(cfd_result_lines(&settled).get(1).map(|(t, _)| t.as_str()), Some("Largest Residual: — in the drag (tolerance 1e-3)"));
    }

    #[test]
    fn cfd_viscosity_keeps_small_values_visible_and_editable_in_pascal_seconds() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "air", "name": "Air", "body": "Bar", "analysis": StudyKind::Cfd.default_analysis()})).unwrap();
        let mut study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        let mut drafts = DragDrafts::new();
        for (viscosity, label) in [(MIN_PANEL_FLUID, "0.000000001"), (0.012345, "0.012345"), (1.002e-3, "0.001002"), (1.825e-5, "0.00001825")] {
            let mut settings = CfdEdit::of(&study.analysis).unwrap();
            settings.fluid[1] = viscosity;
            study.analysis = fit_cfd(settings);
            let (actions, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &study, &Picks::default(), ui, actions));
            assert!(actions.is_empty());
            assert!(texts.windows(3).any(|w| w == ["μ:", label, " Pa·s"]), "missing {label} Pa·s: {texts:?}");
        }

        let (during, release, after) = simulate_drag(
            &egui::Context::default(),
            |ctx, ev| run_panel_widget(ctx, ev, |ui, actions| show_cfd_settings(&mut drafts, &s, &study, &Picks::default(), ui, actions)),
            |t| t == "0.00001825",
            8.0,
        );
        assert!(during.is_empty() && after.is_empty() && drafts.is_empty());
        assert_eq!(release.len(), 1, "{release:?}");
        let (command, params) = &release[0];
        assert_eq!(command, "sim.study.update");
        let edited = params["analysis"]["fluid_viscosity_pa_s"].as_f64().unwrap();
        assert!(edited > 1.825e-5 && edited < 1e-4, "{edited}");
        s.execute(command, params).unwrap();
        let saved = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert_eq!(CfdEdit::of(&saved.analysis).unwrap().fluid[1], edited);
    }

    #[test]
    fn small_settings_survive_focus_loss_and_accept_typed_units() {
        let mut drafts = DragDrafts::new();
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        for (typed, finish, expected) in [
            ("", egui::Key::Enter, None),
            ("2 N", egui::Key::Enter, None),
            ("0.025 mPa·s", egui::Key::Enter, Some(2.5e-5)),
            ("0.125 cP", egui::Key::Tab, Some(1.25e-4)),
            ("0.1", egui::Key::Escape, None),
        ] {
            let ctx = egui::Context::default();
            let mut edits = Vec::new();
            let mut draw = |events| {
                run_panel_widget(&ctx, events, |ui, _| {
                    edits.extend(settings_value(&mut drafts, "air", "cfd:mu", ui, "μ:", "", 1.825e-5, 1e-6, MIN_PANEL_FLUID..=1e3, " Pa·s"));
                });
            };
            draw(Vec::new());
            draw(vec![key(egui::Key::Tab)]);
            draw(Vec::new());
            // Partial text such as "0.025" has the wrong scale until its unit arrives.
            for c in typed.chars() {
                draw(vec![egui::Event::Text(c.to_string())]);
            }
            draw(vec![key(finish)]);
            draw(Vec::new());
            assert_eq!(edits, expected.as_slice(), "{typed:?}");
        }
        // The wing example derives inlet speed from the requested Reynolds number.
        // Clicking through this field must not change the study or invalidate a solve.
        let ctx = egui::Context::default();
        let speed = 0.075_789_036_544_850_5;
        for events in [Vec::new(), vec![key(egui::Key::Tab)], Vec::new(), vec![key(egui::Key::Enter)], Vec::new()] {
            run_panel_widget(&ctx, events, |ui, _| {
                let edit = settings_value(&mut drafts, "wing", "cfd:inlet_vel", ui, "Inlet:", "", speed, 0.05, 0.001..=100.0, " m/s");
                assert_eq!(edit, None);
            });
        }
        let mut limit = Some(1e-6);
        let (_, texts) = body_frame(|ui, _| limit_row(ui, "Limit", "", &mut limit, 1.0, " mm"));
        assert!(texts.iter().any(|t| t == "0.000001"), "{texts:?}");
    }

    #[test]
    fn cfd_study_cards_render_settings_and_results_without_actions() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "c", "name": CFD_STUDY_NAME, "body": "Bar", "analysis": StudyKind::Cfd.default_analysis()}))
            .unwrap();
        let cht = json!({"kind": "cfd_flow", "thermal_coupling": true, "solid_heat_power_w": 5.0, "cell_size_m": 0.004});
        s.execute("sim.study.create", &json!({"id": "h", "name": "Heated", "body": "Bar", "analysis": cht})).unwrap();
        let studies = fx_engine_fea::load_studies(&s.doc).studies;
        let cfd = studies.iter().find(|x| x.id == "c").cloned().unwrap();
        let heated = studies.iter().find(|x| x.id == "h").cloned().unwrap();
        let mut drafts = DragDrafts::new();
        let (actions, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &cfd, &Picks::default(), ui, actions));
        assert!(actions.is_empty(), "drawing alone sends nothing");
        for want in [
            "Flow:",
            "External Wind Tunnel",
            "Internal Duct",
            "Direction:",
            "+X",
            "-Z",
            "Fluid:",
            "Air 20°C",
            "Water 20°C",
            "Custom",
            "ρ:",
            "μ:",
            "Inlet:",
            "Outlet:",
            "Cell:",
            "Auto",
            "Max Steps:",
            "Turbulence (Smagorinsky)",
            "Conjugate Heat Transfer",
        ] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Inlet T:" || t == "Heat Power:" || t == "k:"), "heat settings only with coupling: {texts:?}");
        for mode in [WireFlowMode::External, WireFlowMode::Internal] {
            let mut water = cfd.clone();
            let mut settings = CfdEdit::of(&water.analysis).unwrap();
            settings.mode = mode;
            settings.fluid = FLUID_PRESETS[1].2;
            settings.inlet_velocity_m_s = 0.005_019_034_261_671_008;
            water.analysis = fit_cfd(settings);
            let (actions, texts) = run_panel_widget(&egui::Context::default(), Vec::new(), |ui, actions| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                show_cfd_settings(&mut drafts, &s, &water, &Picks::default(), ui, actions);
            });
            assert!(actions.is_empty());
            let notice = texts.iter().find(|(t, _)| t == "Water covers the whole part. This study excludes waves, buoyancy and cavitation.");
            assert_eq!(notice.is_some(), mode == WireFlowMode::External, "{texts:?}");
            let outlet = texts.iter().position(|(t, _)| t == "Outlet:").unwrap();
            let label = texts[outlet].1;
            if let Some((_, rect)) = notice {
                assert!(rect.height() > 1.5 * label.height(), "the whole water notice must wrap: {rect:?}");
            }
            assert_eq!(texts[outlet + 1].0, "0");
            assert!((texts[outlet + 1].1.center().y - label.center().y).abs() < label.height(), "outlet label and value must stay together");
        }
        let (actions, texts) = body_frame(|ui, actions| show_cfd_settings(&mut drafts, &s, &heated, &Picks::default(), ui, actions));
        assert!(actions.is_empty());
        for want in ["Inlet T:", "Heat Power:", "k:", "c_p:"] {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(texts.iter().any(|t| t.ends_with(" mm")), "a set cell size shows in mm: {texts:?}");
        for id in ["c", "h"] {
            let mut st = State { open: true, selected_study_id: Some(id.into()), ..Default::default() };
            assert!(frame(&mut st, &s).is_empty());
        }
        let mut st = State { open: true, draft_kind: StudyKind::Cfd, creating_study: true, ..Default::default() };
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(STUDY_TYPES.len(), StudyKind::ALL.len());
        assert_eq!(STUDY_TYPES.get(StudyKind::Cfd.index()), Some(&"CFD Airflow"));
        // Switching to CFD drops a shell (the air needs a solid to flow around).
        let mut shelled = cfd.clone();
        shelled.analysis = WireAnalysisType::Static;
        shelled.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let params = kind_switch_params(&shelled, StudyKind::Cfd);
        assert_eq!((params["analysis"].clone(), params["clear_shell"].clone()), (json!(WireAnalysisType::cfd_default()), json!(true)));

        // Results: the card, the view toggles with Streamlines (no Ghost or Vectors) and the chips.
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 1000.0));
        let draw = |st: &mut State| {
            let mut actions = Vec::new();
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    actions.extend(show_card(st, &s, ui, screen));
                });
                out.textures_delta.clear();
                texts = painted_texts(&out).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
            }
            (actions, texts)
        };
        let mut st = crate::tests_support::armed_cfd_state(&s, "h", "Bar", true);
        let (actions, texts) = draw(&mut st);
        assert!(actions.is_empty());
        for want in
            ["CFD Airflow · External Wind Tunnel", "Drag F_D: 0.0123 N", "Max Solid T: 46 °C", "Streamlines", "Velocity", "Pressure", "Temperature"]
        {
            assert!(texts.iter().any(|t| t == want), "`{want}` shows: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Ghost" || t == "Vectors"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Play"), "Play glides the streamline arrows: {texts:?}");
        assert!(!texts.iter().any(|t| t.starts_with("von Mises")), "no stress in an airflow result: {texts:?}");
    }

    /// Two frames of the whole card (it sizes itself on the first): its actions and painted texts.
    fn card_texts(st: &mut State, s: &Session) -> (Vec<(String, Value)>, Vec<String>) {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 2400.0));
        let mut actions = Vec::new();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                actions.extend(show_card(st, s, ui, screen));
            });
            out.textures_delta.clear();
            texts = painted_texts(&out).into_iter().map(|(t, _)| t).collect();
        }
        (actions, texts)
    }

    #[test]
    fn the_new_study_form_stays_closed_beside_a_study_and_opens_on_new() {
        // No study yet: the form shows by itself.
        let mut s = bar_session();
        let mut st = State { open: true, ..Default::default() };
        assert!(new_study_creator_open(&st, 0));
        let (_, texts) = card_texts(&mut st, &s);
        assert!(texts.iter().any(|t| t == "Type:") && texts.iter().any(|t| t == "Create"), "{texts:?}");

        // A CFD study exists: the Static default form is folded away, the study wears its badge.
        s.execute("sim.study.create", &json!({"id": "c", "name": CFD_STUDY_NAME, "body": "Bar", "analysis": StudyKind::Cfd.default_analysis()}))
            .unwrap();
        let mut st = State { open: true, selected_study_id: Some("c".into()), ..Default::default() };
        assert!(!new_study_creator_open(&st, 1));
        let (actions, texts) = card_texts(&mut st, &s);
        assert!(actions.is_empty());
        assert!(!texts.iter().any(|t| t == "Type:" || t == "Create" || t == STATIC_STUDY_NAME), "collapsed: {texts:?}");
        assert!(texts.iter().any(|t| t == "+ New"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "CFD Airflow"), "the active study's physics badge: {texts:?}");

        // `+ New` opens it (and offers Cancel); creating a study folds it again.
        st.creating_study = true;
        assert!(new_study_creator_open(&st, 1));
        let (_, texts) = card_texts(&mut st, &s);
        assert!(texts.iter().any(|t| t == "Type:") && texts.iter().any(|t| t == "Cancel"), "{texts:?}");
        // The ribbon's New Study opens it too.
        let mut st = State { open: true, selected_study_id: Some("c".into()), ..Default::default() };
        crate::request_new_study(&mut st);
        let _ = card_texts(&mut st, &s);
        assert!(st.creating_study && !st.focus_new_study);

        for (kind, badge) in
            [(StudyKind::Cfd, "CFD Airflow"), (StudyKind::Topology, "Topology"), (StudyKind::DropTest, "Drop Test"), (StudyKind::Static, "Static")]
        {
            assert_eq!(study_kind_badge(kind), badge);
        }
    }

    #[test]
    fn the_mesh_line_names_the_element_the_study_solves_with() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "m", "name": STATIC_STUDY_NAME, "body": "Bar"})).unwrap();
        let mut study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        assert!(study.mesh.quadratic);
        assert_eq!(mesh_element_label(&study), "Tet10");
        study.mesh.quadratic = false;
        assert_eq!(mesh_element_label(&study), "Tet4");
        study.mesh.quadratic = true;
        study.analysis = WireAnalysisType::drop_test_default();
        assert_eq!(mesh_element_label(&study), "Tet10", "a drop test solves on the elements the study asks for");
        study.analysis = WireAnalysisType::Static;
        study.shell = Some(WireShellSection { face_names: Vec::new(), thickness_m: 1e-3, offset: 0.0 });
        assert_eq!(mesh_element_label(&study), "Tri3");

        let res = crate::tests_support::sample_completed_solve("m", "Bar");
        let line = mesh_line(&res.summary, "Tet4");
        assert!(line.contains(" Tet4 (min SJ") && !line.contains("Tet10"), "{line}");

        // The drawn footer follows the study: a linear static study never reads Tet10.
        s.execute("sim.study.update", &json!({"id": "m", "mesh": {"quadratic": false}})).unwrap();
        let mut st = crate::tests_support::armed_state(&s, "m", "Bar");
        let (_, texts) = card_texts(&mut st, &s);
        assert!(texts.iter().any(|t| t.starts_with("Mesh: ") && t.contains(" Tet4 (min SJ")), "{texts:?}");
        assert!(!texts.iter().any(|t| t.starts_with("Mesh: ") && t.contains("Tet10")), "{texts:?}");
    }

    #[test]
    fn topology_takes_up_to_100_iterations_names_its_frames_and_drops_stress_jump_noise() {
        for n in [80, 100] {
            let WireAnalysisType::TopologyOpt { max_iterations, .. } = fit_topology(0.4, 3.0, 0.0, n, true, None, TopologyEdges::DEFAULT) else {
                panic!("topology")
            };
            assert_eq!(max_iterations, n, "{n} iterations are never clamped to 60");
        }
        assert_eq!(*TOPOLOGY_PANEL_ITERATIONS.end(), 100);
        assert!(TOPOLOGY_PANEL_ITERATIONS.contains(&80) && TOPOLOGY_PANEL_ITERATIONS.contains(&100));

        // The worker's own labels, not the frame index.
        assert_eq!(iteration_label(8, 9, Some("final")), "Frame 9/9  (final)");
        assert_eq!(iteration_label(4, 9, Some("iter 24")), "Frame 5/9  (iter 24)");
        assert_eq!(iteration_label(4, 9, Some("iter = 24")), "Frame 5/9  (iter 24)");
        assert_eq!(iteration_label(0, 9, Some("iter 0")), "Frame 1/9  uniform start");
        assert_eq!(iteration_label(3, 9, None), "Frame 4/9");

        // Topology results drop the structural stress-jump warning; other warnings stay.
        let jump = "Large element-to-element stress jump (48.0% of peak) near node 12 — refine the mesh or check for a sharp-corner singularity";
        let mut res = crate::tests_support::sample_completed_topology("t", "Bar");
        res.summary.warnings = vec![jump.into(), "Mesh is coarse".into()];
        assert!(is_stress_jump_warning(jump));
        assert_eq!(result_warnings(&res), vec!["Mesh is coarse".to_owned()]);
        // A static result keeps it.
        let mut res = crate::tests_support::sample_completed_solve("s", "Bar");
        res.summary.warnings = vec![jump.into()];
        assert_eq!(result_warnings(&res), vec![jump.to_owned()]);
    }

    #[test]
    fn a_cfd_failure_never_carries_nonlinear_structural_advice() {
        let err = WireError {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            code: fx_fea_types::WireErrorCode::Internal,
            message: "the flow solve did not converge".into(),
            owner: None,
            hint: Some("Try smaller initial_increment, enable line_search, or check contact/support constraints".into()),
            free_motions: Vec::new(),
        };
        let cfd = fx_engine_fea::worker::scope_error_hint(err.clone(), &StudyKind::Cfd.default_analysis());
        let text = fx_engine_fea::worker::SolveFailure::from_wire(cfd.clone()).to_string();
        assert!(!text.contains("initial_increment") && !text.contains("line_search"), "{text}");
        assert_eq!(cfd.hint.as_deref(), Some(fx_engine_fea::worker::CFD_NOT_CONVERGED_HINT));
        let nl = fx_engine_fea::worker::scope_error_hint(err.clone(), &StudyKind::Nonlinear.default_analysis());
        assert_eq!(nl.hint, err.hint, "a nonlinear study keeps its advice");

        // The panel's error card draws the CFD hint.
        let (_, texts) = body_frame(|ui, _| draw_structured_error(ui, &cfd.message, Some(&cfd)));
        assert!(texts.iter().any(|t| t.contains("smaller cell size")), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("line_search")), "{texts:?}");
    }

    #[test]
    fn panel_redraws_share_result_arcs_and_display_export_progress_and_completion_notice() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "drop", "name": "Drop", "body": "Bar"})).unwrap();
        let mut st = crate::tests_support::armed_drop_state(&s, "drop", "Bar");
        st.open = true;
        let res_ptr = std::sync::Arc::as_ptr(st.last_result.as_ref().unwrap());
        let ov_ptr = std::sync::Arc::as_ptr(st.cached_overlay.as_ref().unwrap());
        for _ in 0..3 {
            let (actions, _) = card_texts(&mut st, &s);
            assert!(actions.is_empty());
            assert_eq!(std::sync::Arc::as_ptr(st.last_result.as_ref().unwrap()), res_ptr);
            assert_eq!(std::sync::Arc::as_ptr(st.cached_overlay.as_ref().unwrap()), ov_ptr);
            assert_eq!(std::sync::Arc::strong_count(st.last_result.as_ref().unwrap()), 1);
            assert_eq!(std::sync::Arc::strong_count(st.cached_overlay.as_ref().unwrap()), 1);
        }

        // Start a VTU export into a temp folder and verify the panel renders completion cleanly.
        let dir = std::env::temp_dir().join(format!("fx-ui-fea-panel-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();
        st.export_cache_dir = Some(dir_s);
        crate::export_vtu_selected(&mut st).unwrap();
        let ctx = egui::Context::default();
        for _ in 0..500 {
            crate::tick(&mut st, &s, &ctx);
            if !st.is_exporting() {
                break;
            }
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!st.is_exporting());
        let (_, texts) = card_texts(&mut st, &s);
        assert!(texts.iter().any(|t| t.contains("Saved ") && t.contains(".vtu")), "{texts:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One headless frame of the whole card on `ctx` with `events`: its actions and painted texts.
    fn card_frame_on(ctx: &egui::Context, st: &mut State, s: &Session, events: Vec<egui::Event>) -> (Vec<(String, Value)>, Vec<(String, Rect)>) {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 2400.0));
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            actions = show_card(st, s, ui, screen);
        });
        out.textures_delta.clear();
        (actions, painted_texts(&out))
    }

    /// The rectangle of the painted `label` nearest (vertically) to the painted `row` text.
    fn text_near(texts: &[(String, Rect)], label: &str, row: &str) -> Option<Rect> {
        let y = texts.iter().find(|(t, _)| t == row)?.1.center().y;
        texts.iter().filter(|(t, _)| t == label).map(|(_, r)| *r).min_by(|a, b| (a.center().y - y).abs().total_cmp(&(b.center().y - y).abs()))
    }

    /// Click the card at the text `pick` finds, over move, press and release frames; the actions
    /// the release frame sends.
    fn click_card(ctx: &egui::Context, st: &mut State, s: &Session, pick: impl Fn(&[(String, Rect)]) -> Option<Rect>) -> Vec<(String, Value)> {
        // The floating card sizes itself on its first frame.
        let _ = card_frame_on(ctx, st, s, Vec::new());
        let (_, texts) = card_frame_on(ctx, st, s, Vec::new());
        let at = pick(&texts).map(|r| r.center()).unwrap_or_else(|| panic!("nothing to click in {texts:?}"));
        let press =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        let _ = card_frame_on(ctx, st, s, vec![egui::Event::PointerMoved(at)]);
        let _ = card_frame_on(ctx, st, s, vec![press(true)]);
        card_frame_on(ctx, st, s, vec![press(false)]).0
    }

    fn has_text(texts: &[(String, Rect)], want: &str) -> bool {
        texts.iter().any(|(t, _)| t == want)
    }

    #[test]
    fn newer_or_unreadable_saved_studies_show_a_banner_and_no_study_controls() {
        let cases = [
            (json!({"version": 99, "studies": []}), crate::NEWER_STUDIES_HEADLINE, "99"),
            (json!({"version": 0, "studies": []}), crate::UNREADABLE_STUDIES_HEADLINE, "0"),
            (json!({"version": 1, "studies": "not a list"}), crate::UNREADABLE_STUDIES_HEADLINE, "malformed"),
        ];
        for (raw, headline, detail) in cases {
            let mut s = bar_study_session();
            s.doc_mut().metadata.set(solidcraft_engine::doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, raw.clone()).unwrap();
            let problem = crate::saved_studies(&s).unwrap_err();
            assert_eq!(problem.headline, headline);
            assert!(problem.detail.contains(detail), "{}", problem.detail);

            let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
            let ctx = egui::Context::default();
            let _ = card_frame_on(&ctx, &mut st, &s, Vec::new());
            let (actions, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
            assert!(actions.is_empty());
            assert!(has_text(&texts, headline) && has_text(&texts, &problem.detail), "{texts:?}");
            // No list to edit, nothing to create or solve: not an empty list that invites a new study.
            for gone in ["Studies", "No studies yet. Create one below.", "Create", "Solve Study", "+ New"] {
                assert!(!has_text(&texts, gone), "`{gone}` hidden: {texts:?}");
            }
            // The ribbon's actions refuse with the same headline instead of "create a study first".
            assert_eq!(crate::solve_selected(&mut st, &s), Err(headline.to_owned()));
            assert_eq!(crate::converge_selected(&mut st, &s), Err(headline.to_owned()));
            assert!(!st.is_running());
            // The stored studies stay byte for byte.
            assert_eq!(s.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY), Some(&raw));
        }
        // Supported studies load as before.
        assert_eq!(crate::saved_studies(&bar_study_session()).map(|d| d.studies.len()), Ok(1));
    }

    #[test]
    fn deleting_a_study_asks_to_confirm_and_cancel_keeps_it() {
        let s = bar_study_session();
        let study = first_study(&s);
        let mut st = State { open: true, ..Default::default() };
        let ctx = egui::Context::default();
        let row = format!("{} ({})", study.name, study.body);
        let question = delete_question(&study);
        assert_eq!(question, "Delete \u{201c}Tpl\u{201d}?");

        // `×` only asks.
        let actions = click_card(&ctx, &mut st, &s, |texts| text_near(texts, "×", &row));
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(st.pending_delete_study.as_deref(), Some("tpl"));
        let (_, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
        assert!(has_text(&texts, &question) && !has_text(&texts, &row), "{texts:?}");

        // Cancel keeps the study.
        let actions = click_card(&ctx, &mut st, &s, |texts| text_near(texts, "Cancel", &question));
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(st.pending_delete_study, None);
        let (_, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
        assert!(has_text(&texts, &row) && !has_text(&texts, &question));

        // Asked again, Delete sends the delete.
        let _ = click_card(&ctx, &mut st, &s, |texts| text_near(texts, "×", &row));
        let actions = click_card(&ctx, &mut st, &s, |texts| text_near(texts, "Delete", &question));
        assert_eq!(actions, vec![("sim.study.delete".to_owned(), json!({"id": "tpl"}))]);
        assert_eq!(st.pending_delete_study, None);

        // A confirmation for a study that is gone (deleted elsewhere) is dropped.
        st.pending_delete_study = Some("gone".into());
        let _ = card_frame_on(&ctx, &mut st, &s, Vec::new());
        assert_eq!(st.pending_delete_study, None);
        // Closing the panel drops a pending confirmation.
        st.pending_delete_study = Some("tpl".into());
        crate::set_open(&mut st, Some(false));
        assert_eq!(st.pending_delete_study, None);
    }

    /// One headless frame of the solve bar on `ctx` with `events`: what it asked to solve, and its texts.
    fn solve_bar_frame(
        ctx: &egui::Context,
        st: &State,
        study: &FeaStudy,
        events: Vec<egui::Event>,
    ) -> (Option<(FeaStudy, bool)>, Vec<(String, Rect)>) {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let material = study.material.clone();
        let mut start = None;
        let mut cancel = false;
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ui.set_width(PANEL_WIDTH - 40.0);
            show_solve_bar(st, study, &Ok(()), SolveFix { gap: None, any_gap: None, material: &material }, ui, &mut actions, &mut start, &mut cancel);
        });
        out.textures_delta.clear();
        assert!(actions.is_empty() && !cancel);
        (start, painted_texts(&out))
    }

    fn click_solve_bar(ctx: &egui::Context, st: &State, study: &FeaStudy, label: &str) -> Option<(FeaStudy, bool)> {
        let (_, texts) = solve_bar_frame(ctx, st, study, Vec::new());
        let at = texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("no `{label}` in {texts:?}"));
        let press =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        let _ = solve_bar_frame(ctx, st, study, vec![egui::Event::PointerMoved(at)]);
        let _ = solve_bar_frame(ctx, st, study, vec![press(true)]);
        solve_bar_frame(ctx, st, study, vec![press(false)]).0
    }

    #[test]
    fn re_solve_shows_beside_solve_for_up_to_date_results_and_bypasses_the_cache() {
        let s = bar_study_session();
        let study = first_study(&s);
        let ctx = egui::Context::default();

        // No results yet: Solve only.
        let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
        assert!(!offers_resolve(&st, &study));
        let (_, texts) = solve_bar_frame(&ctx, &st, &study, Vec::new());
        assert!(has_text(&texts, "Solve Study") && !has_text(&texts, "Re-solve"), "{texts:?}");

        // Up-to-date results for this study: Re-solve bypasses the cache, Solve reuses it.
        st.last_result = Some(std::sync::Arc::new(crate::tests_support::sample_completed_solve("tpl", "Bar")));
        st.result_study_id = Some("tpl".into());
        st.status = ResultStatus::UpToDate;
        assert!(offers_resolve(&st, &study));
        let asked = click_solve_bar(&ctx, &st, &study, "Re-solve");
        assert_eq!(asked.map(|(s, bypass)| (s.id, bypass)), Some(("tpl".to_owned(), true)));
        let asked = click_solve_bar(&ctx, &st, &study, "Solve Study");
        assert_eq!(asked.map(|(s, bypass)| (s.id, bypass)), Some(("tpl".to_owned(), false)));

        // Stale results, or another study's: Solve already solves afresh, so no Re-solve.
        st.status = ResultStatus::Stale { reason: "edited".into() };
        assert!(!offers_resolve(&st, &study));
        st.status = ResultStatus::UpToDate;
        st.result_study_id = Some("other".into());
        assert!(!offers_resolve(&st, &study));
        let (_, texts) = solve_bar_frame(&ctx, &st, &study, Vec::new());
        assert!(!has_text(&texts, "Re-solve"));
    }

    #[test]
    fn export_all_frames_is_offered_only_for_frame_series_and_mode_results() {
        use crate::tests_support::{sample_completed_modal, sample_completed_nonlinear, sample_completed_solve};
        use fx_engine_fea::worker::CompletedSolve;
        use std::sync::Arc;
        let s = bar_study_session();
        let study = first_study(&s);
        // Runs the trust section once for `result` and returns the painted texts and the actions.
        let frame = |result: Option<CompletedSolve>, events: Vec<egui::Event>| {
            let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
            if let Some(done) = result {
                st.status = ResultStatus::UpToDate;
                st.last_result = Some(Arc::new(done));
            }
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
            let mut asked = TrustActions::default();
            let mut texts = Vec::new();
            // A layout pass first, so the events land on laid-out buttons.
            for evs in [Vec::new(), events] {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events: evs, ..Default::default() }, |ui| {
                    ui.set_width(PANEL_WIDTH - 40.0);
                    show_trust_section(&st, &study, true, ui, &mut asked);
                });
                out.textures_delta.clear();
                texts = painted_texts(&out);
            }
            (asked, texts)
        };
        let label = "Export All Frames";

        // Static stress has one state, not a series: no button.
        let (_, texts) = frame(Some(sample_completed_solve("tpl", "Bar")), Vec::new());
        assert!(has_text(&texts, "Export .vtu") && !has_text(&texts, label), "{texts:?}");
        // No result yet: no button.
        let (_, texts) = frame(None, Vec::new());
        assert!(!has_text(&texts, label));
        // Mode shapes and a nonlinear load series both offer it.
        for done in [sample_completed_modal("tpl", "Bar"), sample_completed_nonlinear("tpl", "Bar")] {
            let (_, texts) = frame(Some(done), Vec::new());
            assert!(has_text(&texts, label), "{texts:?}");
        }
        // Clicking it asks for the all-frames export.
        let (_, texts) = frame(Some(sample_completed_nonlinear("tpl", "Bar")), Vec::new());
        let at = texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("no `{label}`"));
        let click =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        let (asked, _) = frame(Some(sample_completed_nonlinear("tpl", "Bar")), vec![egui::Event::PointerMoved(at), click(true), click(false)]);
        assert!(asked.export_all_frames && !asked.export_vtu);
    }

    #[test]
    fn a_saved_export_offers_reveal_and_open_and_a_moved_file_is_refused() {
        use crate::export_job::{ExportCompletion, ExportKind};
        use crate::reveal::{FileAction, Platform};
        let s = bar_study_session();
        let study = first_study(&s);
        let reveal = Platform::current().reveal_label();
        let trust_frame = |st: &State, events: Vec<egui::Event>| {
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
            let mut asked = TrustActions::default();
            let mut texts = Vec::new();
            for evs in [Vec::new(), events] {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events: evs, ..Default::default() }, |ui| {
                    ui.set_width(PANEL_WIDTH - 40.0);
                    show_trust_section(st, &study, true, ui, &mut asked);
                });
                out.textures_delta.clear();
                texts = painted_texts(&out);
            }
            (asked, texts)
        };

        // No export yet: no buttons.
        let mut st = State { open: true, selected_study_id: Some("tpl".into()), ..Default::default() };
        let (_, texts) = trust_frame(&st, Vec::new());
        assert!(!has_text(&texts, reveal) && !has_text(&texts, "Open"));

        // A finished export: Reveal and Open act on its file.
        let saved = std::env::temp_dir().join("fx-ui-fea-reveal-panel").join("tpl.vtu");
        st.record_export_outcome(Ok(ExportCompletion { kind: ExportKind::Vtu, path: saved.clone(), triangle_count: None, threshold: None }));
        assert_eq!(st.revealable_export(), Some(saved.as_path()));
        let (_, texts) = trust_frame(&st, Vec::new());
        assert!(has_text(&texts, reveal) && has_text(&texts, "Open"), "{texts:?}");
        for (label, want) in [(reveal, FileAction::Reveal), ("Open", FileAction::Open)] {
            let at = texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("no `{label}`"));
            let click = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            let (asked, _) = trust_frame(&st, vec![egui::Event::PointerMoved(at), click(true), click(false)]);
            assert_eq!(asked.file_action, Some(want), "{label}");
        }

        // A failed export, or a cleared notice, offers nothing.
        st.record_export_outcome(Err("disk full".into()));
        assert_eq!((st.revealable_export(), st.last_export_path.as_ref()), (None, None));
        let (_, texts) = trust_frame(&st, Vec::new());
        assert!(!has_text(&texts, reveal) && !has_text(&texts, "Open"));
        st.last_export_path = Some(saved.clone());
        st.export_notice_is_error = false;
        st.last_export_notice = None;
        assert_eq!(st.revealable_export(), None);

        // The whole card: Reveal on a file that no longer exists reports it and starts nothing.
        assert!(!saved.exists());
        st.last_export_notice = Some(format!("Saved {}", saved.display()));
        let ctx = egui::Context::default();
        let actions = click_card(&ctx, &mut st, &s, |texts| texts.iter().find(|(t, _)| t == reveal).map(|(_, r)| *r));
        assert!(actions.is_empty());
        assert!(st.export_notice_is_error, "{:?}", st.last_export_notice);
        assert!(st.last_export_notice.as_deref().is_some_and(|n| n.contains("no longer exists")), "{:?}", st.last_export_notice);
        assert_eq!(st.revealable_export(), None);
    }

    #[test]
    fn a_missing_or_incompatible_solver_shows_a_banner_with_check_again() {
        use crate::solver_status::SolverStatus;
        let s = bar_study_session();
        let ctx = egui::Context::default();
        let mut st = State { open: true, ..Default::default() };

        // Unknown yet, or ready: no banner.
        for status in [None, Some(SolverStatus::Ready { worker_path: "/w/fea-worker".into(), worker_version: "0.3.0".into() })] {
            st.solver_status = status;
            let _ = card_frame_on(&ctx, &mut st, &s, Vec::new());
            let (_, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
            assert!(!has_text(&texts, "Check Again"), "{texts:?}");
            assert!(has_text(&texts, "Solve Study"));
        }
        // Showing the card unchecked started a check; this test sets the statuses itself.
        st.solver_check = None;

        for status in [SolverStatus::Missing, SolverStatus::Incompatible { worker_path: "/w/fea-worker".into(), reason: "protocol mismatch".into() }]
        {
            let banner = status.banner().unwrap_or_default();
            st.solver_status = Some(status);
            let _ = card_frame_on(&ctx, &mut st, &s, Vec::new());
            let (actions, texts) = card_frame_on(&ctx, &mut st, &s, Vec::new());
            assert!(actions.is_empty());
            assert!(has_text(&texts, &banner) && has_text(&texts, "Check Again"), "{texts:?}");
            // Above the study list, so it is read before any setup.
            let y = |want: &str| texts.iter().find(|(t, _)| t == want).map(|(_, r)| r.top());
            assert!(y(&banner) < y("Studies"), "{texts:?}");
            // The study can still be set up and solved (Solve reports the worker's own error).
            assert!(has_text(&texts, "Solve Study"));
        }

        // Check Again starts a check off the window thread; the old status stays until it reports.
        assert!(!st.is_checking_solver());
        let actions = click_card(&ctx, &mut st, &s, |texts| texts.iter().find(|(t, _)| t == "Check Again").map(|(_, r)| *r));
        assert!(actions.is_empty());
        assert!(st.is_checking_solver());
        assert!(st.solver_status.is_some());
    }

    #[test]
    fn the_solver_is_checked_once_per_panel_opening_off_the_window_thread() {
        let s = bar_session();
        let ctx = egui::Context::default();
        // One host frame: tick, then the card (as the app draws it).
        let host_frame = |st: &mut State| {
            crate::tick(st, &s, &ctx);
            let _ = card_frame_on(&ctx, st, &s, Vec::new());
        };
        let mut st = State::default();
        // Closed: nothing is checked, and ticks alone never start a check.
        host_frame(&mut st);
        assert!(!st.is_checking_solver() && st.solver_status.is_none());
        st.open = true;
        crate::tick(&mut st, &s, &ctx);
        assert!(!st.is_checking_solver(), "only a shown card checks");
        st.open = false;

        // Opening and showing starts one check; ticks only poll it until it reports.
        crate::set_open(&mut st, Some(true));
        host_frame(&mut st);
        assert!(st.is_checking_solver() || st.solver_status.is_some());
        for _ in 0..6000 {
            if st.solver_status.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            crate::tick(&mut st, &s, &ctx);
        }
        let found = st.solver_status.clone();
        assert!(found.is_some(), "the check reports");
        assert!(!st.is_checking_solver());
        // Known: later frames start no new check.
        for _ in 0..3 {
            host_frame(&mut st);
            assert!(!st.is_checking_solver());
        }
        assert_eq!(st.solver_status, found);

        // Closing forgets it, so reopening checks again (fea-worker may have been installed).
        crate::set_open(&mut st, Some(false));
        assert!(st.solver_status.is_none() && !st.is_checking_solver());
        host_frame(&mut st);
        assert!(!st.is_checking_solver());
        crate::set_open(&mut st, Some(true));
        host_frame(&mut st);
        assert!(st.is_checking_solver() || st.solver_status.is_some());
    }

    // ----- Regrade fixes: C1, C2, C3, C4, B1, B2, B6, B13 -----

    /// Run one headless frame of `body` on a persistent `egui::Context` with `events`, returning
    /// emitted actions and painted `(text, rect)` pairs.
    fn run_panel_widget(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut body: impl FnMut(&mut egui::Ui, &mut Vec<(String, Value)>),
    ) -> (Vec<(String, Value)>, Vec<(String, Rect)>) {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 900.0));
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ui.set_width(PANEL_WIDTH - 40.0);
            body(ui, &mut actions);
        });
        out.textures_delta.clear();
        (actions, painted_texts(&out))
    }

    /// Simulate pointer down -> drag across 3 frames -> pointer release on the widget whose
    /// initial painted text matches `predicate`. Returns `(actions_during_drag, actions_on_release, actions_after)`.
    fn simulate_drag(
        ctx: &egui::Context,
        mut draw: impl FnMut(&egui::Context, Vec<egui::Event>) -> (Vec<(String, Value)>, Vec<(String, Rect)>),
        predicate: impl Fn(&str) -> bool,
        dx_per_step: f32,
    ) -> (Vec<(String, Value)>, Vec<(String, Value)>, Vec<(String, Value)>) {
        let (_, texts) = draw(ctx, Vec::new());
        let rect = texts.iter().find(|(t, _)| predicate(t)).map(|(_, r)| *r).unwrap_or_else(|| panic!("no matching widget in {texts:?}"));
        let start = rect.center();
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let mut during = Vec::new();
        // Hover & press
        let (a, _) = draw(ctx, vec![egui::Event::PointerMoved(start)]);
        during.extend(a);
        let (a, _) = draw(ctx, vec![btn(start, true)]);
        during.extend(a);
        // Drag across three frames (well past egui's drag threshold)
        for step in 1..=3 {
            let pos = pos2(start.x + dx_per_step * step as f32, start.y);
            let (a, _) = draw(ctx, vec![egui::Event::PointerMoved(pos)]);
            during.extend(a);
        }
        // Release at final dragged position
        let end = pos2(start.x + dx_per_step * 3.0, start.y);
        let (on_release, _) = draw(ctx, vec![btn(end, false)]);
        // One idle frame after release (must emit no duplicate update)
        let (after, _) = draw(ctx, Vec::new());
        (during, on_release, after)
    }

    #[test]
    fn c4_dragging_shell_thickness_and_settings_commits_once_on_release_without_reverting() {
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "sh",
                "name": "Shell",
                "body": "Bar",
                "constraints": [named_bc(0, "F1:-x")],
                "loads": [named_load(0, "F1:+x")],
                "shell": {"face_names": ["F1:+z"], "thickness_m": 0.002, "offset": 0.0}
            }),
        )
        .unwrap();
        let shell_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "sh").unwrap();
        let picks = Picks::default();

        // 1. Shell thickness DragValue: pointer down -> 3 drag frames -> release emits EXACTLY ONE
        //    update with the final increased thickness (never reverting to 2 mm).
        let ctx = egui::Context::default();
        let mut drafts = DragDrafts::new();
        let (during, on_release, after) = simulate_drag(
            &ctx,
            |ctx, ev| run_panel_widget(ctx, ev, |ui, actions| show_shell_section(&mut drafts, &shell_study, &picks, ui, actions)),
            |t| t == "2.00" || t == "2",
            20.0,
        );
        assert!(during.is_empty(), "must not spam updates mid-drag: {during:?}");
        assert_eq!(on_release.len(), 1, "expected exactly one update on release, got {on_release:?}");
        assert_eq!(on_release[0].0, "sim.study.update");
        let new_t = on_release[0].1["shell"]["thickness_m"].as_f64().unwrap();
        assert!(new_t > 0.0025, "dragged thickness must preserve dragged delta, got {new_t} m");
        assert!(after.is_empty(), "no duplicate update after release: {after:?}");
        assert!(drafts.is_empty(), "draft cleared after commit: {drafts:?}");

        // 2. settings_value (Drop Height) DragValue: pointer down -> 3 drag frames -> release
        //    commits ONCE with the final dragged height (never reverting to 1 m).
        s.execute("sim.study.create", &json!({"id": "dr", "name": "Drop", "body": "Bar", "analysis": StudyKind::DropTest.default_analysis()}))
            .unwrap();
        let drop_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "dr").unwrap();
        let ctx_drop = egui::Context::default();
        let mut drafts_drop = DragDrafts::new();
        let (during, on_release, after) = simulate_drag(
            &ctx_drop,
            |ctx, ev| run_panel_widget(ctx, ev, |ui, actions| show_drop_settings(&mut drafts_drop, &s, &drop_study, ui, actions)),
            |t| t == "1.00" || t == "1.0" || t == "1",
            25.0,
        );
        assert!(during.is_empty(), "no updates during drop height drag: {during:?}");
        assert_eq!(on_release.len(), 1, "expected exactly one update on drop height release: {on_release:?}");
        let new_h = on_release[0].1["analysis"]["drop_height_m"].as_f64().unwrap();
        assert!(new_h > 1.1, "dragged drop height must not revert to 1.0 m, got {new_h} m");
        assert!(after.is_empty(), "no extra update after release: {after:?}");
        assert!(drafts_drop.is_empty());

        // 3. Nonlinear Step (%) DragValue: drag right -> release commits ONCE with increased step.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "nl",
                "name": "NL",
                "body": "Bar",
                "analysis": StudyKind::Nonlinear.default_analysis(),
                "constraints": [named_bc(0, "F1:-x")],
                "loads": [named_load(0, "F1:+x")],
            }),
        )
        .unwrap();
        let nl_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "nl").unwrap();
        let ctx_nl = egui::Context::default();
        let mut drafts_nl = DragDrafts::new();
        let (during, on_release, after) = simulate_drag(
            &ctx_nl,
            |ctx, ev| run_panel_widget(ctx, ev, |ui, actions| show_nonlinear_settings(&mut drafts_nl, &nl_study, ui, actions)),
            |t| t == "25.0" || t == "25",
            20.0,
        );
        assert!(during.is_empty(), "no updates mid-drag: {during:?}");
        assert_eq!(on_release.len(), 1, "exactly one update on release: {on_release:?}");
        let new_inc = on_release[0].1["analysis"]["initial_increment"].as_f64().unwrap();
        assert!(new_inc > 0.25, "dragged initial increment must exceed 0.25, got {new_inc}");
        assert!(after.is_empty());

        // 4. Escape mid-drag cancels the draft and emits zero study updates.
        let ctx_esc = egui::Context::default();
        let mut drafts_esc = DragDrafts::new();
        let (_, texts) = run_panel_widget(&ctx_esc, Vec::new(), |ui, actions| show_shell_section(&mut drafts_esc, &shell_study, &picks, ui, actions));
        let start = texts.iter().find(|(t, _)| t == "2.00" || t == "2").unwrap().1.center();
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let _ = run_panel_widget(&ctx_esc, vec![egui::Event::PointerMoved(start)], |ui, a| {
            show_shell_section(&mut drafts_esc, &shell_study, &picks, ui, a)
        });
        let _ = run_panel_widget(&ctx_esc, vec![btn(start, true)], |ui, a| show_shell_section(&mut drafts_esc, &shell_study, &picks, ui, a));
        let drag_pos = pos2(start.x + 30.0, start.y);
        let (a_mid, _) = run_panel_widget(&ctx_esc, vec![egui::Event::PointerMoved(drag_pos)], |ui, a| {
            show_shell_section(&mut drafts_esc, &shell_study, &picks, ui, a)
        });
        assert!(a_mid.is_empty() && !drafts_esc.is_empty(), "draft must be active mid-drag");
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let (a_esc, _) =
            run_panel_widget(&ctx_esc, vec![esc, btn(drag_pos, false)], |ui, a| show_shell_section(&mut drafts_esc, &shell_study, &picks, ui, a));
        assert!(a_esc.is_empty(), "Escape must cancel drag without committing: {a_esc:?}");
        assert!(drafts_esc.is_empty(), "Escape must clear draft map");
    }

    #[test]
    fn c1_panel_displays_fallback_note_and_isolates_custom_limits_per_rendered_quantity() {
        let s = bar_session();
        let mut st = crate::tests_support::armed_transient_state(&s, "th-ui", "Bar");
        st.open = true;
        st.set_quantity(ResultQuantity::HeatFluxWm2);
        st.set_custom_scale(0.0, 50_000.0);
        // Step to earlier frame (no Heat Flux -> Temperature fallback).
        st.set_active_increment(1);
        let sf = st.last_result.as_ref().unwrap().surface_field.clone().unwrap();
        let ov = st.cached_overlay.clone().unwrap();
        let (_, texts) = body_frame(|ui, _| {
            let mut rebuild = false;
            show_quantity_chips(&mut st, ui, &sf, &mut rebuild);
            show_legend(&mut st, ui, &ov);
        });
        assert!(texts.iter().any(|t| t == "Showing Temperature — Heat Flux unavailable on this frame"), "fallback note must be visible: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("Min 20")), "Temperature legend auto-scales to 20..60: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("50000")), "Heat Flux custom limit must not bleed into Temperature legend: {texts:?}");

        // Step back to final frame -> Heat Flux custom range returns and fallback note clears.
        st.set_active_increment(2);
        let ov2 = st.cached_overlay.clone().unwrap();
        let (_, texts2) = body_frame(|ui, _| {
            let mut rebuild = false;
            show_quantity_chips(&mut st, ui, &sf, &mut rebuild);
            show_legend(&mut st, ui, &ov2);
        });
        assert!(!texts2.iter().any(|t| t.contains("unavailable on this frame")), "fallback note clears on Heat Flux frame: {texts2:?}");
        assert!(texts2.iter().any(|t| t.contains("Max 50000")), "Heat Flux custom range restored: {texts2:?}");
    }

    #[test]
    fn c2_study_edit_marks_sweep_and_optimize_reports_stale_and_disables_apply_optimal() {
        let (mut s, study) = sweep_session(true);
        let mut sp = SweepPoint::new(80.0, "80 mm");
        sp.mass_kg = Some(0.06);
        sp.max_von_mises_pa = Some(30e6);
        sp.min_safety_factor = Some(4.0);
        let sweep_rep = SweepReport {
            study_id: study.id.clone(),
            parameter: "len".into(),
            unit: "mm".into(),
            original_expression: "100 mm".into(),
            points: vec![sp],
            warnings: Vec::new(),
            provisional_feasibility: false,
        };
        let opt_rep = optimize_report();

        let mut st = State { open: true, ..Default::default() };
        st.record_sweep_report(&s, sweep_rep);
        st.record_optimize_report(&s, opt_rep);

        // Before study edit: NOT stale, Apply Optimal clicks and emits parameters.change.
        let ctx = egui::Context::default();
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(!texts.iter().any(|(t, _)| t == REPORT_STALE_NOTICE));
        let (actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert_eq!(actions.len(), 1, "fresh report enables Apply Optimal");

        // Applying only the varied parameter keeps reports current!
        s.execute("parameters.change", &json!({"name": "len", "expression": "75 mm"})).unwrap();
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(!texts.iter().any(|(t, _)| t == REPORT_STALE_NOTICE));

        // Now edit a load on the study -> both reports become Historical / Stale and Apply / Apply Optimal are disabled!
        s.execute(
            "sim.study.update",
            &json!({"id": study.id, "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [500.0, 0.0, 0.0]}]}),
        )
        .unwrap();
        let updated_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|x| x.id == study.id).unwrap();

        let (_, _, opt_texts) = optimizer_frame(&ctx, &mut st, &s, &updated_study, Vec::new());
        assert!(opt_texts.iter().any(|(t, _)| t == "Historical / Stale"), "stale badge shows: {opt_texts:?}");
        assert!(opt_texts.iter().any(|(t, _)| t == REPORT_STALE_NOTICE), "stale notice shows: {opt_texts:?}");
        let (stale_opt_actions, _) = click_text(&ctx, &mut st, &s, &updated_study, "Apply Optimal");
        assert!(stale_opt_actions.is_empty(), "Apply Optimal must be disabled when stale: {stale_opt_actions:?}");

        let (_, _, sweep_texts) = sweep_frame(&ctx, &mut st, &s, &updated_study, Vec::new());
        assert!(sweep_texts.iter().any(|(t, _)| t == "Historical / Stale"));
        assert!(sweep_texts.iter().any(|(t, _)| t == REPORT_STALE_NOTICE));
        let apply_rect = sweep_texts.iter().find(|(t, _)| t == "Apply").unwrap().1;
        let at = apply_rect.center();
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let _ = sweep_frame(&ctx, &mut st, &s, &updated_study, vec![egui::Event::PointerMoved(at)]);
        let _ = sweep_frame(&ctx, &mut st, &s, &updated_study, vec![press(true)]);
        let (stale_sweep_actions, _, _) = sweep_frame(&ctx, &mut st, &s, &updated_study, vec![press(false)]);
        assert!(stale_sweep_actions.is_empty(), "Sweep Apply must be disabled when stale: {stale_sweep_actions:?}");
    }

    #[test]
    fn c3_and_b6_shell_mass_distinction_and_provisional_warnings_show_in_sweep_and_optimize() {
        let (s, mut study) = sweep_session(true);
        study.shell = Some(WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.0 });

        let mut sp = SweepPoint::new(10.0, "10 mm");
        sp.mass_kg = Some(0.0785);
        sp.modeled_mass_kg = Some(0.0157);
        sp.first_freq_hz = Some(164.0);
        sp.min_safety_factor = Some(7.92);
        sp.provisional_feasibility = true;
        sp.warnings = vec!["Assumed fallback structural steel (no CAD material assigned)".into()];
        let sweep_rep = SweepReport {
            study_id: study.id.clone(),
            parameter: "len".into(),
            unit: "mm".into(),
            original_expression: "10 mm".into(),
            points: vec![sp],
            warnings: vec!["Assumed fallback structural steel (no CAD material assigned)".into()],
            provisional_feasibility: true,
        };

        let mut opt_rep = optimize_report();
        opt_rep.evaluations[1].modeled_mass_kg = Some(0.0157);
        opt_rep.evaluations[1].provisional_feasibility = true;
        opt_rep.evaluations[1].warnings = vec!["Inferred faces used in boundary bindings".into()];
        opt_rep.provisional_feasibility = true;
        opt_rep.warnings = vec!["Assumed fallback structural steel".into(), "Unsettled airflow (steady_converged = false)".into()];

        let (_, sweep_texts) = body_frame(|ui, actions| show_sweep_report(ui, &sweep_rep, false, true, actions));
        for want in [
            "Provisional",
            "CAD Mass (g)",
            "Modeled Shell Mass (g)",
            "78.5",
            "15.7",
            "7.92 *",
            SHELL_MASS_MISMATCH_NOTICE,
            "• Assumed fallback structural steel (no CAD material assigned)",
        ] {
            assert!(sweep_texts.iter().any(|t| t == want), "sweep lacks `{want}`: {sweep_texts:?}");
        }

        let (_, opt_texts) = body_frame(|ui, actions| show_optimize_report(ui, &opt_rep, false, true, actions));
        for want in [
            "Provisional Feasibility",
            SHELL_MASS_MISMATCH_NOTICE,
            "CAD mass: 60 g · Modeled shell mass: 15.7 g",
            "• Assumed fallback structural steel",
            "• Unsettled airflow (steady_converged = false)",
            "• Inferred faces used in boundary bindings",
        ] {
            assert!(opt_texts.iter().any(|t| t == want), "optimize lacks `{want}`: {opt_texts:?}");
        }

        // Shell modal results distinguish Modeled Shell Mass from solid Total Mass.
        let mut st = crate::tests_support::armed_modal_state(&s, "m", "Bar");
        let modal = st.last_result.as_ref().unwrap().summary.modal.clone().unwrap();
        let (_, shell_modal_texts) = body_frame(|ui, _| show_modal_results(&mut st, ui, &modal, true, Color32::WHITE));
        assert!(shell_modal_texts.iter().any(|t| t.starts_with("Modeled Shell Mass:")), "{shell_modal_texts:?}");
        let (_, solid_modal_texts) = body_frame(|ui, _| show_modal_results(&mut st, ui, &modal, false, Color32::WHITE));
        assert!(solid_modal_texts.iter().any(|t| t.starts_with("Total Mass:")), "{solid_modal_texts:?}");
    }

    #[test]
    fn provisional_strength_blocks_apply_optimal_only_when_strength_is_requested() {
        let mut report = optimize_report();
        report.evaluations[1].safety_assessment.as_mut().unwrap().status = SafetyStatus::Diagnostic;
        assert_eq!(optimize_apply_state(&report, report.best().unwrap(), false), OptimizeApplyState::Provisional);
        report.evaluations[1].safety_assessment = None;
        assert_eq!(optimize_apply_state(&report, report.best().unwrap(), false), OptimizeApplyState::Provisional);
        report.constraints.min_safety_factor = None;
        assert_eq!(optimize_apply_state(&report, report.best().unwrap(), false), OptimizeApplyState::Qualified);
    }

    #[test]
    fn c1_and_b4_apply_optimal_requires_current_verified_feasible_winner() {
        let (mut s, study) = sweep_session(true);
        let ctx = egui::Context::default();

        // 1. Current, verified, feasible winner: Apply Optimal enabled, Try Infeasible Design hidden.
        let mut st = State { open: true, ..Default::default() };
        st.record_optimize_report(&s, optimize_report());
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "Apply Optimal"), "{texts:?}");
        assert!(!texts.iter().any(|(t, _)| t == "Try Infeasible Design"), "feasible winner must not offer infeasible action");
        let (actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert_eq!(actions, vec![("parameters.change".to_owned(), json!({"name": "len", "expression": "75 mm"}))]);

        // 2. C1 infeasible best_index (e.g. exp2b_unmet_and_budget, 0 designs met limits):
        // Apply Optimal is disabled; separate "Try Infeasible Design" applies the closest point.
        let mut infeasible_rep = optimize_report();
        infeasible_rep.best_index = Some(2);
        infeasible_rep.best_objective = Some(0.044);
        st.record_optimize_report(&s, infeasible_rep.clone());
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "Apply Optimal"), "{texts:?}");
        assert!(texts.iter().any(|(t, _)| t == "Try Infeasible Design"), "infeasible report must offer explicit fallback action: {texts:?}");
        let (opt_actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert!(opt_actions.is_empty(), "Apply Optimal must be disabled on infeasible best_index: {opt_actions:?}");
        let (try_actions, _) = click_text(&ctx, &mut st, &s, &study, "Try Infeasible Design");
        assert_eq!(try_actions, vec![("parameters.change".to_owned(), json!({"name": "len", "expression": "55 mm"}))]);

        // 3. B4 provisional winner (decoupled CAD/shell mass or fallback assumptions):
        // Apply Optimal is disabled even when best_index is available and feasible.
        let mut provisional_rep = optimize_report();
        provisional_rep.evaluations[1].modeled_mass_kg = Some(0.0157);
        provisional_rep.evaluations[1].provisional_feasibility = true;
        provisional_rep.provisional_feasibility = true;
        st.record_optimize_report(&s, provisional_rep);
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "Provisional Feasibility"), "{texts:?}");
        assert!(!texts.iter().any(|(t, _)| t == "Try Infeasible Design"), "provisional report should not offer infeasible button");
        let (prov_actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert!(prov_actions.is_empty(), "Apply Optimal must be disabled on provisional result: {prov_actions:?}");

        // Report-level provisional_feasibility alone also blocks Apply Optimal.
        let mut report_prov_only = optimize_report();
        report_prov_only.provisional_feasibility = true;
        st.record_optimize_report(&s, report_prov_only);
        let (prov_only_actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
        assert!(prov_only_actions.is_empty(), "report-level provisional_feasibility must block Apply Optimal: {prov_only_actions:?}");

        // 4. Failed candidate with forced best_index: Apply Optimal not offered, summary says no design solved.
        let mut failed_rep = optimize_report();
        failed_rep.best_index = Some(3);
        failed_rep.best_objective = None;
        st.record_optimize_report(&s, failed_rep.clone());
        assert!(optimize_summary_lines(&failed_rep).last().is_some_and(|(t, warn)| *warn && t == "No design was solved"));
        let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
        assert!(!texts.iter().any(|(t, _)| t == "Apply Optimal"), "failed best_index must not show Apply Optimal: {texts:?}");
        assert!(!texts.iter().any(|(t, _)| t == "Try Infeasible Design"));

        // 5. Missing or non-finite objective on a feasible candidate blocks Apply Optimal.
        for bad_obj in [None, Some(f64::NAN), Some(f64::INFINITY)] {
            let mut bad_obj_rep = optimize_report();
            bad_obj_rep.evaluations[1].objective_value = bad_obj;
            bad_obj_rep.best_objective = bad_obj;
            st.record_optimize_report(&s, bad_obj_rep.clone());
            assert!(optimize_summary_lines(&bad_obj_rep).last().is_some_and(|(t, warn)| *warn && t.contains("valid objective")));
            let (_, _, texts) = optimizer_frame(&ctx, &mut st, &s, &study, Vec::new());
            assert!(!texts.iter().any(|(t, _)| t == "Try Infeasible Design"));
            let (bad_actions, _) = click_text(&ctx, &mut st, &s, &study, "Apply Optimal");
            assert!(bad_actions.is_empty(), "invalid objective {bad_obj:?} must block Apply Optimal: {bad_actions:?}");
        }

        // 6. Stale infeasible report disables Apply Optimal and hides Try Infeasible Design.
        st.record_optimize_report(&s, infeasible_rep);
        s.execute(
            "sim.study.update",
            &json!({"id": study.id, "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [500.0, 0.0, 0.0]}]}),
        )
        .unwrap();
        let updated_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|x| x.id == study.id).unwrap();
        let (_, _, stale_texts) = optimizer_frame(&ctx, &mut st, &s, &updated_study, Vec::new());
        assert!(!stale_texts.iter().any(|(t, _)| t == "Try Infeasible Design"), "stale infeasible report must not allow applying");
        let (stale_actions, _) = click_text(&ctx, &mut st, &s, &updated_study, "Apply Optimal");
        assert!(stale_actions.is_empty(), "stale infeasible report must disable Apply Optimal: {stale_actions:?}");
    }

    #[test]
    fn b1_drop_velocity_mode_shows_only_active_inputs_and_seeds_launch_velocity() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "dr", "name": "Drop", "body": "Bar", "analysis": StudyKind::DropTest.default_analysis()}))
            .unwrap();
        let study_add = fx_engine_fea::load_studies(&s.doc).studies.remove(0);
        // A new drop study from the panel stores an explicit velocity mode.
        assert!(matches!(study_add.analysis, WireAnalysisType::DropTest { velocity_mode: Some(WireDropVelocityMode::AddToDropHeight), .. }));

        // AddToDropHeight shows Drop Height + Extra Velocity, NOT Launch Velocity.
        let mut drafts = DragDrafts::new();
        let (_, texts_add) = body_frame(|ui, a| show_drop_settings(&mut drafts, &s, &study_add, ui, a));
        assert!(texts_add.iter().any(|t| t == "Drop Height:"));
        assert!(texts_add.iter().any(|t| t == "Extra Velocity (m/s):"));
        assert!(!texts_add.iter().any(|t| t == "Launch Velocity (m/s):"));

        // Switching to ReplaceDropHeight with zero initial_velocity seeds non-zero downward speed.
        let fitted = fit_drop(
            &study_add.analysis,
            DropEdit {
                drop_height_m: 1.0,
                initial_velocity_m_s: [0.0; 3],
                velocity_mode: WireDropVelocityMode::ReplaceDropHeight,
                floor_normal: [0.0, 0.0, 1.0],
                floor_offset_m: fx_fea_types::default_floor_offset_m(),
                floor_friction: fx_fea_types::default_floor_friction(),
                duration_s: fx_fea_types::default_drop_duration_s(),
                frames: fx_fea_types::default_drop_frames(),
                nonlinear_geometry: true,
            },
        );
        let WireAnalysisType::DropTest { velocity_mode, initial_velocity_m_s, .. } = fitted else { panic!("drop") };
        assert_eq!(velocity_mode, Some(WireDropVelocityMode::ReplaceDropHeight));
        assert!(initial_velocity_m_s[2] < -4.0, "expected ~-4.43 m/s downward launch velocity, got {initial_velocity_m_s:?}");

        // ReplaceDropHeight shows ONLY Launch Velocity + ignored-height note, hiding Drop Height.
        let mut study_rep = study_add.clone();
        study_rep.analysis = fitted;
        let (_, texts_rep) = body_frame(|ui, a| show_drop_settings(&mut drafts, &s, &study_rep, ui, a));
        assert!(!texts_rep.iter().any(|t| t == "Drop Height:"), "Drop Height must be hidden in Replace mode: {texts_rep:?}");
        assert!(texts_rep.iter().any(|t| t == "Launch Velocity (m/s):"));
        assert!(texts_rep.iter().any(|t| t.contains("Drop height is ignored")));

        // A study saved before the mode existed, with a start velocity, runs and shows as
        // Replace (the older meaning); any edit from the panel then stores that mode.
        let mut study_old = study_add.clone();
        if let WireAnalysisType::DropTest { velocity_mode, initial_velocity_m_s, .. } = &mut study_old.analysis {
            *velocity_mode = None;
            *initial_velocity_m_s = [0.0, 0.0, -2.0];
        }
        let (_, texts_old) = body_frame(|ui, a| show_drop_settings(&mut drafts, &s, &study_old, ui, a));
        assert!(!texts_old.iter().any(|t| t == "Drop Height:"), "an old study with a velocity reads as Replace: {texts_old:?}");
        assert!(texts_old.iter().any(|t| t == "Launch Velocity (m/s):"));
    }

    #[test]
    fn b2_duplicate_preload_names_are_detected_flagged_and_disabled() {
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "nl",
                "name": "NL",
                "body": "Bar",
                "analysis": StudyKind::Nonlinear.default_analysis(),
                "constraints": [named_bc(0, "F1:-x")],
                "loads": [
                    {"kind": "force_on_faces", "name": "Bolt", "face_names": ["F1:+x"], "force_n": [100.0, 0.0, 0.0]},
                    {"kind": "force_on_faces", "name": "Bolt", "face_names": ["F1:+y"], "force_n": [0.0, 50.0, 0.0]},
                    {"kind": "force_on_faces", "name": "Shared", "face_names": ["F1:+z"], "force_n": [0.0, 0.0, 20.0]},
                    {"kind": "heat_flux", "name": "Shared", "face_names": ["F1:-y"], "flux_w_m2": 500.0},
                    {"kind": "force_on_faces", "name": "Unique", "face_names": ["F1:-z"], "force_n": [10.0, 0.0, 0.0]},
                ]
            }),
        )
        .unwrap();
        let study = fx_engine_fea::load_studies(&s.doc).studies.remove(0);

        // Detects BOTH mechanical-mechanical (`Bolt`) and mechanical-thermal (`Shared`) duplicates.
        let dupes = duplicate_load_names(&study.loads);
        assert!(dupes.contains("Bolt") && dupes.contains("Shared") && !dupes.contains("Unique"), "{dupes:?}");

        let ctx = egui::Context::default();
        let mut drafts = DragDrafts::new();
        let (_, texts) = run_panel_widget(&ctx, Vec::new(), |ui, a| show_nonlinear_settings(&mut drafts, &study, ui, a));
        assert!(texts.iter().any(|(t, _)| t == "Bolt (duplicate)"), "{texts:?}");
        assert!(texts.iter().any(|(t, _)| t == "Shared (duplicate)"), "{texts:?}");
        assert!(texts.iter().any(|(t, _)| t == "Unique"), "{texts:?}");
        assert!(texts.iter().any(|(t, _)| t == DUPLICATE_PRELOAD_HINT), "{texts:?}");

        // Clicking a disabled duplicate chip emits zero actions; clicking `Unique` selects it!
        let mut click_chip = |label: &str| {
            let pos = texts.iter().find(|(t, _)| t == label).unwrap().1.center();
            let btn = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            let _ = run_panel_widget(&ctx, vec![egui::Event::PointerMoved(pos)], |ui, a| show_nonlinear_settings(&mut drafts, &study, ui, a));
            let _ = run_panel_widget(&ctx, vec![btn(true)], |ui, a| show_nonlinear_settings(&mut drafts, &study, ui, a));
            run_panel_widget(&ctx, vec![btn(false)], |ui, a| show_nonlinear_settings(&mut drafts, &study, ui, a)).0
        };
        assert!(click_chip("Bolt (duplicate)").is_empty(), "duplicate mechanical load must be disabled");
        assert!(click_chip("Shared (duplicate)").is_empty(), "duplicate mechanical-thermal load must be disabled");
        let unique_actions = click_chip("Unique");
        assert_eq!(unique_actions.len(), 1);
        assert_eq!(unique_actions[0].1["analysis"]["preload_loads"], json!(["Unique"]));
    }

    #[test]
    fn b13_negligible_heat_flow_displays_absolute_residual_without_spurious_percent_warning() {
        let uniform = WireThermalSummary {
            min_temperature_c: 35.0,
            max_temperature_c: 35.0,
            max_heat_flux_w_m2: 1e-12,
            total_heat_in_w: 2.6e-12,
            total_heat_out_w: 1.4e-12,
            heat_balance_error_rel: 0.462,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(1.2e-12),
            heat_flow_negligible: true,
            boundary_heat_flows: Vec::new(),
        };
        let (text, warn, tip) = thermal_heat_balance_line(&uniform);
        assert_eq!(text, "Heat Balance: 0.0 W (negligible flow)");
        assert!(!warn, "uniform-temperature bar must not trigger mesh-refinement alert");
        assert!(tip.is_some_and(|s| s.contains("effectively zero")));
        let (_, painted) = body_frame(|ui, _| show_thermal_results(ui, &uniform, &[], Color32::WHITE));
        assert!(painted.iter().any(|t| t == "Heat Balance: 0.0 W (negligible flow)"), "{painted:?}");
        assert!(!painted.iter().any(|t| t.contains("46.2")), "must not show spurious % error: {painted:?}");

        // Genuine heat imbalance still warns with relative %.
        let imbalanced = WireThermalSummary {
            total_heat_in_w: 10.0,
            total_heat_out_w: 8.8,
            heat_balance_error_rel: 0.12,
            heat_balance_abs_w: Some(1.2),
            heat_flow_negligible: false,
            ..uniform
        };
        let (text2, warn2, tip2) = thermal_heat_balance_line(&imbalanced);
        assert_eq!(text2, "Heat Balance: 12.00%");
        assert!(warn2);
        assert!(tip2.is_some_and(|s| s.contains("refine the mesh")));
    }
}
