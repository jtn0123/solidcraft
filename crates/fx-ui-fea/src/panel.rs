//! Floating Simulation (FEA) workspace card rendered through `solidcraft_ui_kit::Container`.

use egui::{Color32, Id, Rect, RichText, Stroke, Vec2, pos2};
use fx_engine_fea::assembly::{LiveBodyEntry, study_body_label};
#[cfg(not(target_arch = "wasm32"))]
use fx_fea_types::WireStage;
use fx_fea_types::{
    ConvergenceReport, ConvergenceVerdict, FeaStudy, FeaStudyBody, WireAnalysisType, WireBucklingSummary, WireConstraint, WireError, WireErrorCode,
    WireFaceRef, WireLoad, WireLocalMeshSize, WireMaterial, WireMeshQuality, WireMeshSettings, WireModalSummary, WireStressJumpStats, WireTie,
    WireTieSuggestion,
};
use serde_json::{Value, json};
use solidcraft_engine::Session;
use solidcraft_theme::Tokens;
use solidcraft_ui_kit::frame::Side;
use solidcraft_ui_kit::{BackingTooltipExt, Container, Slider, Surface};

use crate::overlay::{
    BAND_COUNT, ContourStyle, OverlayMesh, ResultQuantity, auto_deform_scale, auto_deform_scale_for_frame, band_colors, colormap_rgb,
    quantity_available,
};
use crate::pins::{ProbeHit, fmt_value, probe_vertex};
use crate::{HeadlineSafetyFactor, PickedFace, ResultStatus, SetupEdit, SetupEditItem, State, StudyKind, headline_safety_factor, picked_faces};

const PANEL_WIDTH: f32 = 312.0;

struct MaterialPreset {
    short: &'static str,
    label: &'static str,
    young_pa: f64,
    poisson: f64,
    density_kg_m3: f64,
    yield_pa: f64,
}

const MATERIAL_PRESETS: &[MaterialPreset] = &[
    MaterialPreset { short: "Steel", label: "Structural Steel", young_pa: 200e9, poisson: 0.30, density_kg_m3: 7850.0, yield_pa: 250e6 },
    MaterialPreset { short: "Al 6061", label: "Aluminum 6061-T6", young_pa: 68.9e9, poisson: 0.33, density_kg_m3: 2700.0, yield_pa: 276e6 },
    MaterialPreset { short: "Ti-6Al-4V", label: "Titanium Ti-6Al-4V", young_pa: 114e9, poisson: 0.34, density_kg_m3: 4430.0, yield_pa: 880e6 },
    MaterialPreset { short: "ABS", label: "ABS Plastic", young_pa: 2.2e9, poisson: 0.35, density_kg_m3: 1050.0, yield_pa: 40e6 },
];

fn preset_material(idx: usize) -> WireMaterial {
    let p = MATERIAL_PRESETS.get(idx).unwrap_or(&MATERIAL_PRESETS[0]);
    WireMaterial {
        name: p.label.to_owned(),
        young_pa: p.young_pa,
        poisson: p.poisson,
        density_kg_m3: Some(p.density_kg_m3),
        yield_pa: Some(p.yield_pa),
    }
}

fn band_color32(rgba: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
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

    let t = Tokens::get();
    let top = rect.top() + t.space_8;
    let bottom = (rect.bottom() - t.space_8).max(top + 160.0);
    let left = (rect.right() - PANEL_WIDTH - t.space_8).max(rect.left() + t.space_8);
    let right = (rect.right() - t.space_8).max(left + 200.0);
    let bounds = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
    if !bounds.is_positive() || bounds.width() < 200.0 {
        return actions;
    }

    let ctx = ui.ctx().clone();
    let doc_data = fx_engine_fea::load_studies(&session.doc);
    let studies = doc_data.studies;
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
    // The probe's safety factor uses the material the study solves with (the CAD one when followed).
    let active_yield = st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id)).and_then(|s| {
        let cad = s.use_cad_material.then(|| fx_engine_fea::cad_material::cad_material_for_body(session, &s.body)).flatten();
        fx_engine_fea::cad_material::effective_material(s, cad.as_ref()).yield_pa
    });
    if st.yield_pa != active_yield {
        st.yield_pa = active_yield;
        let prev = st.probe.take();
        st.probe = prev.and_then(|p| probe_vertex(st, p.vertex, p.corner));
    }

    let picked = picked_faces(session);
    let container = Container::floating_card(Surface::Panel);
    let mut close_clicked = false;
    let mut start_solve_study: Option<FeaStudy> = None;
    let mut cancel_solve = false;
    let mut rebuild_overlay_needed = false;
    let mut trust = TrustActions::default();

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

                        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                            // 1. Study list + create new
                            show_study_selector(st, &studies, &bodies, ui, &mut actions);

                            // 2. Solve bar & results/legend right near the top when results exist
                            if let Some(active) = st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id)) {
                                ui.add_space(t.space_4);
                                let readiness = crate::study_readiness(active, crate::solve_density(session, active));
                                show_solve_bar(st, active, &readiness, ui, &mut start_solve_study, &mut cancel_solve);
                                show_results_section(st, ui, &mut rebuild_overlay_needed);
                                show_trust_section(st, active, ui, &mut trust);
                                ui.add_space(t.space_4);
                                show_study_editor(st, session, active, &picked, ui, &mut actions);
                            } else {
                                show_results_section(st, ui, &mut rebuild_overlay_needed);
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
    if let Some(study) = start_solve_study {
        st.start_job(session, study);
        ctx.request_repaint();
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
    // Failures land in the panel's export notice.
    if trust.export_vtu {
        let _ = crate::export_vtu_selected(st);
    }
    if trust.export_report {
        let _ = crate::export_report_selected(st, session);
    }
    actions
}

fn show_study_selector(st: &mut State, studies: &[FeaStudy], bodies: &[String], ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.label(RichText::new("Studies").strong().size(t.font_small).color(t.text_dim));

    if studies.is_empty() {
        ui.label(RichText::new("No studies yet. Create one below.").size(t.font_small).color(t.text_dim));
    } else {
        for study in studies {
            let selected = st.selected_study_id.as_deref() == Some(study.id.as_str());
            ui.horizontal(|ui| {
                let text = format!("{} ({})", study.name, study.body);
                if ui.selectable_label(selected, text).clicked() {
                    st.selected_study_id = Some(study.id.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").backing_on_hover_text("Delete study").clicked() {
                        actions.push(("sim.study.delete".to_owned(), json!({"id": study.id})));
                    }
                });
            });
        }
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
        };
        if ui.add_enabled(can_create, egui::Button::new("+ New")).backing_on_hover_text(tip).clicked() {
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
    ui.horizontal(|ui| {
        ui.label(RichText::new("Type:").size(t.font_small).color(t.text_dim));
        let mut idx = st.draft_kind.index();
        let segments = solidcraft_ui_kit::Segments { small: true, compact: true, ..Default::default() };
        let changed = ui.push_id("fx_fea_draft_kind", |ui| solidcraft_ui_kit::segmented(ui, &mut idx, &STUDY_TYPES, segments)).inner;
        if changed {
            let from = default_study_name(st.draft_kind);
            st.draft_kind = StudyKind::from_index(idx);
            // Follow the default name to the new type; a name the user typed stays.
            if st.draft_study_name.trim() == from {
                st.draft_study_name = default_study_name(st.draft_kind).to_owned();
            }
        }
    });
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

/// The study type selector's choices, in [`StudyKind::ALL`]'s order.
const STUDY_TYPES: [&str; 3] = ["Static", "Modal", "Buckling"];
/// Default names of a new study of each type.
pub const STATIC_STUDY_NAME: &str = "Static Study";
pub const MODAL_STUDY_NAME: &str = "Modal Study";
pub const BUCKLING_STUDY_NAME: &str = "Buckling Study";

/// The default name of a new study of `kind`.
#[must_use]
pub const fn default_study_name(kind: StudyKind) -> &'static str {
    match kind {
        StudyKind::Static => STATIC_STUDY_NAME,
        StudyKind::Modal => MODAL_STUDY_NAME,
        StudyKind::Buckling => BUCKLING_STUDY_NAME,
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
        | WireConstraint::Cylindrical { name, face_names, face_refs, .. } => (name, (face_names, face_refs)),
    }
}

fn load_parts_mut(l: &mut WireLoad) -> (&mut String, Option<FacesMut<'_>>) {
    match l {
        WireLoad::ForceOnFaces { name, face_names, face_refs, .. }
        | WireLoad::Pressure { name, face_names, face_refs, .. }
        | WireLoad::RemoteLoad { name, face_names, face_refs, .. }
        | WireLoad::BearingLoad { name, face_names, face_refs, .. } => (name, Some((face_names, face_refs))),
        WireLoad::Gravity { name, .. } | WireLoad::Centrifugal { name, .. } => (name, None),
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
    };
    format!("{detail} `{name}`: {}", faces.join(", "))
}

/// A one-line summary of a load for its row.
#[must_use]
pub fn describe_load(l: &WireLoad) -> String {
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
    }
}

/// Three drag values for a vector shown in display units (`factor` display units per SI unit).
fn vec3_editor(ui: &mut egui::Ui, label: &str, unit: &str, v: &mut [f64; 3], factor: f64, speed: f64) -> bool {
    let t = Tokens::get();
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{label} ({unit}):")).size(t.font_small).color(t.text_dim));
        for (k, axis) in ["X:", "Y:", "Z:"].iter().enumerate() {
            let mut shown = v[k] * factor;
            if ui.add(egui::DragValue::new(&mut shown).speed(speed).prefix(*axis)).changed() && shown.is_finite() {
                v[k] = shown / factor;
                changed = true;
            }
        }
    });
    changed
}

/// One drag value shown in display units.
fn scalar_editor(ui: &mut egui::Ui, label: &str, v: &mut f64, factor: f64, speed: f64) -> bool {
    let t = Tokens::get();
    let mut shown = *v * factor;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(t.font_small).color(t.text_dim));
        if ui.add(egui::DragValue::new(&mut shown).speed(speed)).changed() && shown.is_finite() {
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
                        if ui.add(egui::DragValue::new(&mut mm).speed(0.01)).changed() && mm.is_finite() {
                            *m = mm * 1e-3;
                        }
                    }
                }
            });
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
            scalar_editor(ui, "P (MPa):", pressure_pa, 1e-6, 0.1);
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
            scalar_editor(ui, "Speed (rpm):", angular_velocity_rad_s, 60.0 / std::f64::consts::TAU, 10.0);
            vec3_editor(ui, "Axis", "-", axis, 1.0, 0.01);
            vec3_editor(ui, "Through", "mm", point_m, 1e3, 1.0);
        }
    }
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

/// The picks `study` can bind from the faces picked in the 3D view.
#[must_use]
pub fn study_picks(study: &FeaStudy, picked: &[PickedFace]) -> Picks {
    if !study.is_multibody() {
        return Picks { names: picked_on(picked, &study.body), refs: Vec::new(), labels: Vec::new() };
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
        let info = fx_engine_fea::cad_material::cad_material_info(&session.doc, &study.body);
        let text = match (&info.assigned, &info.material) {
            (_, Some(m)) => format!("CAD: {}", describe(m)),
            (Some(name), None) => format!("CAD: {name} has no elastic data (using {})", study.material.name),
            (None, None) => format!("CAD: none assigned (using {})", study.material.name),
        };
        let colour = if info.material.is_some() { t.text } else { t.warning };
        ui.add(egui::Label::new(RichText::new(text).size(t.font_small).color(colour)).wrap());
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
    }
}

/// The mesh section: global size, through-thickness layers and local face refinements.
fn show_mesh_section(st: &mut State, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.label(RichText::new("Mesh (Tet10)").strong().size(t.font_small).color(t.text_dim));
    let mut mesh_mm = study.mesh.target_size_m.map_or(0.0, |m| m * 1000.0);
    let slider_opts = Slider { format: format_mm, ..Default::default() };
    let mesh_resp = solidcraft_ui_kit::slider(ui, &mut mesh_mm, 0.0..=25.0, slider_opts);
    if mesh_resp.drag_stopped() || (mesh_resp.changed() && !mesh_resp.dragged()) {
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
            st.editing = (!editing_this).then(|| SetupEdit { study_id: study.id.clone(), index: i, item: SetupEditItem::LocalSize(local.clone()) });
        }
        if editing_this && let Some(SetupEdit { item: SetupEditItem::LocalSize(work), .. }) = st.editing.as_mut() {
            let mut size = work.target_size_m;
            let outcome = edit_frame(ui, &mut work.name, Some((&mut work.face_names, &mut work.face_refs)), picks, |ui| {
                scalar_editor(ui, "Size (mm):", &mut size, 1e3, 0.05);
            });
            work.target_size_m = size;
            match outcome {
                Some(true) => {
                    let mut next_mesh = study.mesh.clone();
                    if let Some(slot) = next_mesh.local_sizes.get_mut(i) {
                        *slot = work.clone();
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
        ui.add(egui::DragValue::new(&mut st.draft_local_size_mm).speed(0.05).range(0.01..=1000.0));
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

fn show_study_editor(
    st: &mut State,
    session: &Session,
    study: &FeaStudy,
    picked: &[PickedFace],
    ui: &mut egui::Ui,
    actions: &mut Vec<(String, Value)>,
) {
    let t = Tokens::get();
    // An edit of another study, or of an item that is gone, is dropped.
    if st.editing.as_ref().is_some_and(|e| {
        e.study_id != study.id
            || match e.item {
                SetupEditItem::Constraint(_) => e.index >= study.constraints.len(),
                SetupEditItem::Load(_) => e.index >= study.loads.len(),
                SetupEditItem::LocalSize(_) => e.index >= study.mesh.local_sizes.len(),
            }
    }) {
        st.editing = None;
    }
    let picks = study_picks(study, picked);
    let live = fx_engine_fea::assembly::list_live_bodies(&session.doc, &session.model.state());
    ui.separator();
    show_analysis_section(session, study, ui, actions);
    if live.len() >= 2 || study.is_multibody() {
        ui.add_space(t.space_4);
        show_bodies_section(session, study, &live, ui, actions);
    }
    ui.add_space(t.space_4);
    show_material_section(st, session, study, ui, actions);
    ui.add_space(t.space_4);
    show_mesh_section(st, study, &picks, ui, actions);
    if study.bodies.len() >= 2 {
        ui.add_space(t.space_4);
        show_ties_section(st, session, study, &picks, ui, actions);
    }

    // Shared face picker status
    ui.add_space(t.space_4);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Supports & Loads").strong().size(t.font_small).color(t.text_dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.checkbox(&mut st.show_glyphs, "Show").backing_on_hover_text("Show supports and loads in the 3D view").changed() {
                st.bump_revision();
            }
        });
    });
    if picks.is_empty() {
        let on = if study.is_multibody() { "the study's bodies".to_owned() } else { format!("`{}`", study.body) };
        hint(ui, &format!("Pick face(s) on {on} in the 3D view to bind supports or loads."));
    } else if study.is_multibody() {
        let summary: Vec<String> = picks.refs.iter().map(|r| ref_label(&picks.labels, r)).collect();
        ui.add(egui::Label::new(RichText::new(format!("Picked: {}", summary.join(", "))).size(t.font_small).color(t.accent)).wrap());
    } else {
        let summary: Vec<String> = picked
            .iter()
            .filter(|f| f.body == study.body)
            .map(|f| if f.inferred { format!("{} (inferred)", f.face_name) } else { f.face_name.clone() })
            .collect();
        ui.add(egui::Label::new(RichText::new(format!("Picked: {}", summary.join(", "))).size(t.font_small).color(t.accent)).wrap());
    }

    show_constraints(st, study, &picks, ui, actions);
    ui.add_space(t.space_4);
    if study.analysis.is_modal() {
        hint(ui, "Loads: not used. A modal study finds free vibration, which loads do not change.");
    } else {
        if study.analysis.is_buckle() {
            hint(ui, "Loads are the buckling preload: each load factor (λ) multiplies them.");
        }
        show_loads(st, study, &picks, ui, actions);
    }
}

/// The per-body results table of a multi-body solve (nothing for one body).
fn show_body_results(ui: &mut egui::Ui, sum: &fx_fea_types::WireResultSummary, value_color: Color32) {
    if sum.body_summaries.is_empty() {
        return;
    }
    let t = Tokens::get();
    ui.add_space(t.space_4);
    egui::Grid::new("fx_fea_body_table").num_columns(4).spacing(Vec2::new(t.space_6, t.space_2)).striped(true).show(ui, |ui| {
        for head in ["Body", "Peak σ (MPa)", "|u| (mm)", "SF"] {
            ui.label(RichText::new(head).size(t.font_small).strong().color(t.text_dim));
        }
        ui.end_row();
        for body in &sum.body_summaries {
            ui.add(egui::Label::new(RichText::new(&body.id).size(t.font_small).color(t.text)).truncate());
            ui.label(RichText::new(format!("{:.3}", body.max_von_mises_pa * 1e-6)).size(t.font_small).color(value_color));
            ui.label(RichText::new(format!("{:.5}", body.max_displacement_m * 1e3)).size(t.font_small).color(value_color));
            let sf = body.min_safety_factor.filter(|v| v.is_finite()).map_or_else(|| "—".to_owned(), |v| format!("{v:.2}"));
            ui.label(RichText::new(sf).size(t.font_small).color(value_color));
            ui.end_row();
        }
    });
}

/// A new study body for the live body `entry`.
fn study_body_for(entry: &LiveBodyEntry, use_cad_material: bool) -> FeaStudyBody {
    FeaStudyBody { key: entry.key.clone(), label: entry.world_name.clone(), use_cad_material, material: None, mesh: None }
}

/// `study` with the live body `entry` added. A single-body study first takes its own body as
/// body 0 (its supports and loads are bound there).
#[must_use]
pub fn with_body_added(study: &FeaStudy, live: &[LiveBodyEntry], entry: &LiveBodyEntry) -> FeaStudy {
    let mut next = study.clone();
    if next.bodies.is_empty()
        && let Some(primary) = live.iter().find(|e| e.world_name == study.body)
    {
        next.bodies.push(study_body_for(primary, study.use_cad_material));
    }
    if !next.bodies.iter().any(|b| b.key == entry.key) {
        next.bodies.push(study_body_for(entry, study.use_cad_material));
    }
    next
}

/// `study` without its body `index`: references to it go, later bodies' references shift down,
/// and supports, loads, refinements and ties left with no faces are dropped.
#[must_use]
pub fn without_body(study: &FeaStudy, index: usize) -> FeaStudy {
    let mut next = study.clone();
    if index >= next.bodies.len() {
        return next;
    }
    next.bodies.remove(index);
    let gone = u32::try_from(index).unwrap_or(u32::MAX);
    let remap = |refs: &mut Vec<WireFaceRef>| {
        refs.retain(|r| r.body != gone);
        for r in refs.iter_mut() {
            if r.body > gone {
                r.body -= 1;
            }
        }
    };
    // An item bound only by names is on body 0: it goes with body 0.
    let keep = |names: &mut Vec<String>, refs: &mut Vec<WireFaceRef>| -> bool {
        if refs.is_empty() {
            return !(gone == 0 && !names.is_empty());
        }
        remap(refs);
        names.clear();
        names.extend(refs.iter().map(|r| r.face.clone()));
        !refs.is_empty()
    };
    next.constraints.retain_mut(|c| {
        let (names, refs) = c.faces_mut();
        keep(names, refs)
    });
    next.loads.retain_mut(|l| match l.faces_mut() {
        Some((names, refs)) => keep(names, refs),
        None => true,
    });
    next.mesh.local_sizes.retain_mut(|l| keep(&mut l.face_names, &mut l.face_refs));
    next.ties.retain_mut(|tie| {
        remap(&mut tie.main);
        remap(&mut tie.secondary);
        !tie.main.is_empty() && !tie.secondary.is_empty() && tie.main.iter().all(|m| tie.secondary.iter().all(|s| s.body != m.body))
    });
    if let Some(first) = next.bodies.first() {
        next.body = if first.label.trim().is_empty() { first.key.definition.clone() } else { first.label.clone() };
    }
    next
}

/// A `sim.study.update` replacing a study's bodies and everything bound to them.
fn bodies_update(next: &FeaStudy) -> (String, Value) {
    (
        "sim.study.update".to_owned(),
        json!({
            "id": next.id,
            "body": next.body,
            "bodies": next.bodies,
            "ties": next.ties,
            "constraints": next.constraints,
            "loads": next.loads,
            "mesh": next.mesh,
        }),
    )
}

/// The Bodies section: which live bodies the study analyses (kept by stable instance key) and
/// each one's material.
fn show_bodies_section(session: &Session, study: &FeaStudy, live: &[LiveBodyEntry], ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.label(RichText::new("Bodies").strong().size(t.font_small).color(t.text_dim));
    hint(ui, "Tick the bodies to analyse together. Each part instance is kept by its placement, so renaming or reordering parts keeps it.");
    for entry in live {
        let index = study.bodies.iter().position(|b| b.key == entry.key);
        let primary = !study.is_multibody() && entry.world_name == study.body;
        let mut included = index.is_some() || primary;
        let last = primary || (study.bodies.len() == 1 && index.is_some());
        ui.push_id(("fx_fea_body", &entry.key.definition, &entry.key.occurrence_path), |ui| {
            ui.horizontal_wrapped(|ui| {
                let resp = ui
                    .add_enabled(!last, egui::Checkbox::new(&mut included, RichText::new(&entry.world_name).size(t.font_small)))
                    .backing_on_hover_text(if last { "A study needs at least one body" } else { "Analyse this body in the study" });
                if resp.changed() {
                    let next = match (included, index) {
                        (true, None) => Some(with_body_added(study, live, entry)),
                        (false, Some(i)) => Some(without_body(study, i)),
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
                if use_cad {
                    let cad = fx_engine_fea::cad_material::cad_material_for_body(session, &entry.world_name);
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
                actions.push(bodies_update(&without_body(study, i)));
            }
        });
    }
}

/// Whether a suggestion is already a confirmed tie of `study`.
fn suggestion_confirmed(study: &FeaStudy, s: &WireTieSuggestion) -> bool {
    study.ties.iter().any(|tie| {
        let same = tie.main.contains(&s.main) && tie.secondary.contains(&s.secondary);
        let swapped = tie.main.contains(&s.secondary) && tie.secondary.contains(&s.main);
        same || swapped
    })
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
            });
        });
    }
    if let Some(tie) = confirm {
        let mut next = study.ties.clone();
        next.push(tie);
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "ties": next})));
    }
}

/// Whether an edit of a number field is finished: a drag released, or a typed or stepped change.
fn edit_done(resp: &egui::Response) -> bool {
    resp.drag_stopped() || (resp.changed() && !resp.dragged())
}

/// The study type (Static | Modal | Buckling) and its settings: the modal mode count and
/// frequency window, or the buckling mode count and shift.
fn show_analysis_section(session: &Session, study: &FeaStudy, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Study type").strong().size(t.font_small).color(t.text_dim));
        let current = StudyKind::of(&study.analysis);
        let mut idx = current.index();
        let segments = solidcraft_ui_kit::Segments { small: true, compact: true, ..Default::default() };
        let changed = ui.push_id(("fx_fea_study_kind", &study.id), |ui| solidcraft_ui_kit::segmented(ui, &mut idx, &STUDY_TYPES, segments)).inner;
        if changed && StudyKind::from_index(idx) != current {
            let analysis = StudyKind::from_index(idx).default_analysis();
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
        }
    });
    if let WireAnalysisType::Buckle { modes, shift } = &study.analysis {
        show_buckle_settings(study, *modes, *shift, ui, actions);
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
    if let Some(n) = modes_stepper(ui, *modes) {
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
                let resp = ui.add(egui::DragValue::new(v).speed(1.0).range(lo..=1e9).suffix(" Hz"));
                changed |= edit_done(&resp);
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

/// A mode-count stepper (`−`, the count, `+`) over `1..=MAX_PANEL_MODES`; returns a new count.
fn modes_stepper(ui: &mut egui::Ui, modes: u32) -> Option<u32> {
    let t = Tokens::get();
    let mut out = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Modes:").size(t.font_small).color(t.text_dim));
        let top = MAX_PANEL_MODES.max(modes);
        if ui.add_enabled(modes > 1, egui::Button::new("−").small()).backing_on_hover_text("One mode fewer").clicked() {
            out = Some(modes.saturating_sub(1).max(1));
        }
        let mut n = modes;
        let resp = ui.add(egui::DragValue::new(&mut n).speed(0.1).range(1..=top));
        if edit_done(&resp) && n != modes {
            out = Some(n.clamp(1, top));
        }
        if ui.add_enabled(modes < MAX_PANEL_MODES, egui::Button::new("+").small()).backing_on_hover_text("One mode more").clicked() {
            out = Some((modes + 1).min(MAX_PANEL_MODES));
        }
    });
    out
}

/// The buckling settings: the mode count and an optional load-factor shift.
fn show_buckle_settings(study: &FeaStudy, modes: u32, shift: Option<f64>, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let push = |actions: &mut Vec<(String, Value)>, modes: u32, shift: Option<f64>| {
        let analysis = WireAnalysisType::Buckle { modes, shift: shift.filter(|v| v.is_finite()) };
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "analysis": analysis})));
    };
    if let Some(n) = modes_stepper(ui, modes) {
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
        if let Some(v) = slot.as_mut() {
            let resp = ui.add(egui::DragValue::new(v).speed(0.05).range(-1e6..=1e6).prefix("λ ≈ "));
            changed |= edit_done(&resp);
        }
        if changed && slot != shift {
            push(actions, modes, slot);
        }
    });
    if study.constraints.is_empty() || study.loads.is_empty() {
        hint(ui, "Linear buckling needs supports and at least one load: the load factors scale that preload.");
    }
}

fn show_constraints(st: &mut State, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let mut remove: Option<usize> = None;
    for (i, c) in study.constraints.iter().enumerate() {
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
            st.editing = (!editing_this).then(|| SetupEdit { study_id: study.id.clone(), index: i, item: SetupEditItem::Constraint(c.clone()) });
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
                    let mut next = study.constraints.clone();
                    if let Some(slot) = next.get_mut(i) {
                        *slot = work.clone();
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

fn show_loads(st: &mut State, study: &FeaStudy, picks: &Picks, ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    let mut remove: Option<usize> = None;
    for (i, load) in study.loads.iter().enumerate() {
        let editing_this = st.editing.as_ref().is_some_and(|e| e.study_id == study.id && e.index == i && matches!(e.item, SetupEditItem::Load(_)));
        let (edit, rm, hovered) = item_row(ui, describe_load(load), editing_this);
        if hovered {
            st.hovered_load_idx = Some(i);
        }
        if rm {
            remove = Some(i);
        }
        if edit {
            st.editing = (!editing_this).then(|| SetupEdit { study_id: study.id.clone(), index: i, item: SetupEditItem::Load(load.clone()) });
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
                    let mut next = study.loads.clone();
                    if let Some(slot) = next.get_mut(i) {
                        *slot = work.clone();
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
            let taken: Vec<&str> = study
                .loads
                .iter()
                .map(|l| match l {
                    WireLoad::ForceOnFaces { name, .. }
                    | WireLoad::Pressure { name, .. }
                    | WireLoad::RemoteLoad { name, .. }
                    | WireLoad::BearingLoad { name, .. }
                    | WireLoad::Gravity { name, .. }
                    | WireLoad::Centrifugal { name, .. } => name.as_str(),
                })
                .collect();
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

fn show_solve_bar(
    st: &State,
    study: &FeaStudy,
    readiness: &Result<(), String>,
    ui: &mut egui::Ui,
    start_solve_study: &mut Option<FeaStudy>,
    cancel_solve: &mut bool,
) {
    let t = Tokens::get();
    ui.separator();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (st, study, readiness, start_solve_study, cancel_solve);
        ui.label(RichText::new("Native fea-worker is required to solve (browser solve not yet available).").size(t.font_small).color(t.text_dim));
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
            };
            ui.horizontal(|ui| {
                if ui.add_enabled(ready, egui::Button::new("Solve Study")).backing_on_hover_text(tip).clicked() {
                    *start_solve_study = Some(study.clone());
                }
                if !ready {
                    let why = match kind {
                        StudyKind::Modal => "Needs a material density",
                        StudyKind::Buckling if crate::needs_mass(study) && !study.constraints.is_empty() => "Needs a material density",
                        StudyKind::Static | StudyKind::Buckling => "Add >=1 support & >=1 load",
                    };
                    ui.label(RichText::new(why).size(t.font_small).color(t.text_dim));
                }
            });
        }
    }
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

fn show_results_section(st: &mut State, ui: &mut egui::Ui, rebuild_overlay_needed: &mut bool) {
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

    // Deduplicated warnings across inferred face bindings + solver summary warnings.
    let mut all_warnings: Vec<String> = Vec::new();
    for w in res.inferred_face_warnings.iter().chain(res.summary.warnings.iter()) {
        if !all_warnings.iter().any(|existing| existing == w) {
            all_warnings.push(w.clone());
        }
    }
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

    let sum = &res.summary;
    if sum.modal.is_some() || sum.buckling.is_some() {
        if let Some(buckling) = &sum.buckling {
            show_buckling_results(st, ui, buckling, value_color);
        } else if let Some(modal) = &sum.modal {
            show_modal_results(st, ui, modal, value_color);
        }
        ui.label(
            RichText::new(format!(
                "Mesh: {} nodes, {} Tet10 (min SJ {:.3})  |  {}+{} ms",
                sum.node_count, sum.element_count, sum.min_scaled_jacobian, sum.mesh_elapsed_ms, sum.solve_elapsed_ms
            ))
            .size(t.font_small)
            .color(t.text_dim),
        );
        if is_up_to_date && let Some(sf) = &res.surface_field {
            show_mode_view(st, ui, sf, rebuild_overlay_needed);
        }
        return;
    }
    let headline_sf = headline_safety_factor(st);
    let sf_text = match headline_sf {
        HeadlineSafetyFactor::Value(sf) => format!("  (SF {sf:.2})"),
        HeadlineSafetyFactor::None | HeadlineSafetyFactor::Withheld => String::new(),
    };
    ui.label(
        RichText::new(format!("Peak von Mises (nodal avg): {:.3} MPa{sf_text}", sum.max_von_mises_pa * 1e-6)).size(t.font_small).color(value_color),
    );
    if headline_sf == HeadlineSafetyFactor::Withheld {
        draw_pill(ui, "SF withheld (probable singularity)", t.form_error, t.form_error_fill)
            .backing_on_hover_text("The mesh study's stress keeps rising as the mesh refines: the peak is a singularity, not a real stress");
    }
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
    ui.label(
        RichText::new(format!(
            "Mesh: {} nodes, {} Tet10 (min SJ {:.3})  |  {}+{} ms",
            sum.node_count, sum.element_count, sum.min_scaled_jacobian, sum.mesh_elapsed_ms, sum.solve_elapsed_ms
        ))
        .size(t.font_small)
        .color(t.text_dim),
    );
    ui.label(RichText::new(format!("Equilibrium err: {:.2e}", sum.equilibrium_error_rel)).size(t.font_small).color(t.text_dim));
    show_body_results(ui, sum, value_color);

    if is_up_to_date && let Some(sf) = &res.surface_field {
        ui.add_space(t.space_4);
        show_view_toggles(st, ui);
        if st.show_overlay {
            show_quantity_chips(st, ui, sf, rebuild_overlay_needed);

            // Deformation scale slider
            ui.horizontal(|ui| {
                ui.label(RichText::new("Deform:").size(t.font_small).color(t.text_dim));
                if ui.small_button("Auto").clicked() {
                    st.deform_scale = auto_deform_scale(sf);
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
        if let Some(hit) = st.probe.clone() {
            show_probe_readout(st, ui, &hit);
        } else if st.probe_mode {
            ui.label(RichText::new("Click the model to probe a node.").size(t.font_small).color(t.text_dim));
        }
    }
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
    if let Some(hit) = st.probe.clone() {
        show_probe_readout(st, ui, &hit);
    } else if st.probe_mode && !sf.frames.is_empty() {
        ui.label(RichText::new("Click the model to probe a node.").size(t.font_small).color(t.text_dim));
    }
}

/// The automatic mode-shape amplitude, as a percentage of the model's size.
const AUTO_MODE_PCT: f32 = 8.0;

/// The field selector chips: every quantity of a static result, the displacement ones of a mode.
fn show_quantity_chips(st: &mut State, ui: &mut egui::Ui, sf: &fx_fea_types::WireSurfaceField, rebuild_overlay_needed: &mut bool) {
    let t = Tokens::get();
    let frame = st.active_frame();
    ui.add_space(t.space_2);
    ui.horizontal_wrapped(|ui| {
        for q in ResultQuantity::ALL.into_iter().filter(|q| !frame.is_mode || q.is_displacement()) {
            let available = quantity_available(sf, frame, q);
            let chip = ui.add_enabled(available, egui::Button::selectable(st.quantity == q, q.short_label_for(frame.is_mode)));
            let chip =
                if available { chip.backing_on_hover_text(q.label_for(frame.is_mode)) } else { chip.backing_on_hover_text("Not in these results") };
            if chip.clicked() && st.quantity != q {
                st.quantity = q;
                st.range_override = None;
                *rebuild_overlay_needed = true;
            }
        }
    });
}

/// Modal results: total mass, rigid-body modes, the clickable mode table and the animation bar.
fn show_modal_results(st: &mut State, ui: &mut egui::Ui, modal: &WireModalSummary, value_color: Color32) {
    let t = Tokens::get();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Total Mass: {:.3} kg", modal.total_mass_kg)).size(t.font_small).color(value_color));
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

/// Fallback conservative note when the worker sent none.
const BUCKLING_CONSERVATIVE_NOTE: &str =
    "Linear buckling assumes perfect geometry and elastic material: real parts with imperfections usually buckle at a lower load.";

/// Linear buckling results: the always-shown conservative warning, the BLF₁ headline, the
/// clickable load-factor table and the shared animation bar.
fn show_buckling_results(st: &mut State, ui: &mut egui::Ui, buckling: &WireBucklingSummary, value_color: Color32) {
    let t = Tokens::get();
    let warning = if buckling.conservative_warning.trim().is_empty() { BUCKLING_CONSERVATIVE_NOTE } else { buckling.conservative_warning.as_str() };
    egui::Frame::new()
        .fill(t.warning.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, t.warning))
        .corner_radius(t.radius_sm)
        .inner_margin(t.space_6)
        .show(ui, |ui| {
            ui.label(RichText::new("Conservative upper bound").strong().size(t.font_small).color(t.warning));
            ui.add(egui::Label::new(RichText::new(warning).size(t.font_small).color(t.text)).wrap());
        });
    ui.add_space(t.space_2);
    match buckling.modes.first() {
        Some(first) => {
            let color = load_factor_color(first.load_factor);
            ui.label(RichText::new(format!("Critical BLF₁ = {}", fmt_value(first.load_factor as f32))).strong().color(color));
            if !first.load_factor.is_finite() || first.load_factor <= 1.0 {
                ui.add(egui::Label::new(RichText::new("Buckles at or below the applied preload (λ ≤ 1).").size(t.font_small).color(t.error)).wrap());
            }
        }
        None => {
            ui.add(
                egui::Label::new(
                    RichText::new("No positive buckling load factor: the loads do not buckle the part (for example pure tension).")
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
            let text = RichText::new(fmt_value(m.load_factor as f32)).size(t.font_small).color(load_factor_color(m.load_factor));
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
    export_report: bool,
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

fn show_convergence(ui: &mut egui::Ui, report: &ConvergenceReport) {
    let t = Tokens::get();
    let (label, level) = verdict_badge(report.verdict);
    let (fg, bg) = trust_colors(level);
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
}

/// Trust & Diagnostics: the stress-jump indicator, mesh quality, the 3-level mesh study, and the
/// `.vtu` / HTML report exports.
fn show_trust_section(st: &State, study: &FeaStudy, ui: &mut egui::Ui, out: &mut TrustActions) {
    let t = Tokens::get();
    let current =
        st.last_result.as_ref().filter(|r| st.status == ResultStatus::UpToDate && st.selected_study_id.as_deref() == Some(r.study_id.as_str()));
    ui.add_space(t.space_4);
    ui.separator();
    ui.label(RichText::new("Trust & Diagnostics").strong().size(t.font_small).color(t.text_dim));
    if let Some(res) = current {
        // A mode shape has no stress, so no stress-jump estimate.
        if res.summary.modal.is_none() && res.summary.buckling.is_none() {
            show_stress_jump(ui, res.summary.stress_jump.as_ref());
        }
        show_mesh_quality(ui, res.summary.mesh_quality.as_ref(), res.summary.min_scaled_jacobian);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if study.analysis.is_static() {
        let ready = !study.constraints.is_empty() && !study.loads.is_empty() && !st.is_running();
        let tip = if st.probe.is_some() && st.is_overlay_valid() {
            "Solve on Coarse, Medium and Fine meshes and track the stress at the probe"
        } else {
            "Solve on Coarse, Medium and Fine meshes and track the peak stress"
        };
        ui.add_space(t.space_2);
        if ui.add_enabled(ready, egui::Button::new("Mesh Study (3-level)")).backing_on_hover_text(tip).clicked() {
            out.converge = true;
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = study;
    }
    if let Some(why) = st.last_converge_error.as_ref().filter(|_| study.analysis.is_static()) {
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
            .add_enabled(can, egui::Button::new("Export .vtu"))
            .backing_on_hover_text("Save the results for ParaView in the cache's exports folder")
            .clicked()
        {
            out.export_vtu = true;
        }
        if ui
            .add_enabled(can, egui::Button::new("HTML Report"))
            .backing_on_hover_text("Save a self-contained engineering report in the cache's exports folder")
            .clicked()
        {
            out.export_report = true;
        }
    });
    if let Some(notice) = &st.last_export_notice {
        let color = if st.export_notice_is_error { t.form_error } else { t.text_dim };
        ui.add(egui::Label::new(RichText::new(notice).size(t.font_small).color(color)).wrap());
    }
}

/// One row of view toggles: overlay, banded or smooth contours, mesh edges, pins, BC glyphs, probe.
fn show_view_toggles(st: &mut State, ui: &mut egui::Ui) {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        changed |= ui.toggle_value(&mut st.show_overlay, "Overlay").backing_on_hover_text("Show the result contour on the model").changed();
        let mut banded = st.style == ContourStyle::Banded;
        let label = if banded { "Bands" } else { "Smooth" };
        if ui.toggle_value(&mut banded, label).backing_on_hover_text("Switch between stepped bands and a smooth colour ramp").changed() {
            st.style = if banded { ContourStyle::Banded } else { ContourStyle::Smooth };
            changed = true;
        }
        changed |= ui.toggle_value(&mut st.show_mesh_edges, "Mesh").backing_on_hover_text("Show the element edges").changed();
        changed |= ui.toggle_value(&mut st.show_pins, "Pins").backing_on_hover_text("Label the maximum and minimum").changed();
        changed |= ui.toggle_value(&mut st.show_glyphs, "BCs").backing_on_hover_text("Show supports and loads").changed();
        changed |= ui.toggle_value(&mut st.probe_mode, "Probe").backing_on_hover_text("Click the model to read values at a node").changed();
    });
    if changed {
        st.bump_revision();
    }
}

/// Stepped (or smooth) legend with Min/Mid/Max ticks and the Auto/Fixed range controls.
fn show_legend(st: &mut State, ui: &mut egui::Ui, overlay: &OverlayMesh) {
    let t = Tokens::get();
    let (lo, hi) = overlay.active_range(st.range_override);
    let unit = overlay.unit();
    ui.add_space(t.space_2);
    let title = if unit.is_empty() { overlay.quantity_label().to_owned() } else { format!("{} ({unit})", overlay.quantity_label()) };
    ui.label(RichText::new(title).size(t.font_small).color(t.text));
    if !overlay.field_available {
        ui.label(RichText::new("This field is not in these results.").size(t.font_small).color(t.warning));
        return;
    }
    let bar_size = Vec2::new(ui.available_width().max(120.0), 12.0);
    let (rect, _) = ui.allocate_exact_size(bar_size, egui::Sense::hover());
    let painter = ui.painter();
    match st.style {
        ContourStyle::Banded => {
            let colors = band_colors(&t);
            let step_w = rect.width() / BAND_COUNT as f32;
            for (i, c) in colors.iter().enumerate() {
                let x0 = rect.left() + i as f32 * step_w;
                let seg = Rect::from_min_max(pos2(x0, rect.top()), pos2(x0 + step_w, rect.bottom()));
                painter.rect_filled(seg, 0.0, band_color32(*c));
            }
        }
        ContourStyle::Smooth => {
            let steps = 48usize;
            let step_w = rect.width() / steps as f32;
            for i in 0..steps {
                let u = (i as f32 + 0.5) / steps as f32;
                let x0 = rect.left() + i as f32 * step_w;
                let seg = Rect::from_min_max(pos2(x0, rect.top()), pos2(x0 + step_w, rect.bottom()));
                painter.rect_filled(seg, 0.0, solidcraft_theme::srgb(colormap_rgb(&t, u)));
            }
        }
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

    let mut fixed = st.range_override.is_some();
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui.checkbox(&mut fixed, "Fixed range").backing_on_hover_text("Hold the colour range while results change").changed() {
            st.range_override = fixed.then_some((lo, hi));
            changed = true;
        }
        if let Some((mut a, mut b)) = st.range_override {
            let speed = f64::from(((b - a).abs() * 0.01).max(1e-6));
            let ra = ui.add(egui::DragValue::new(&mut a).speed(speed));
            let rb = ui.add(egui::DragValue::new(&mut b).speed(speed));
            if (ra.changed() || rb.changed()) && a.is_finite() && b.is_finite() {
                st.range_override = Some((a, b));
                changed = true;
            }
            if ui.small_button("Reset").backing_on_hover_text("Use the results' own minimum and maximum").clicked() {
                st.range_override = None;
                changed = true;
            }
        } else {
            ui.label(RichText::new("Auto").size(t.font_small).color(t.text_dim));
        }
    });
    if changed {
        st.bump_revision();
    }
}

/// Values at the probed node, with a Clear button.
fn show_probe_readout(st: &mut State, ui: &mut egui::Ui, hit: &ProbeHit) {
    let t = Tokens::get();
    let r = &hit.readout;
    let modal = st.active_frame().is_mode;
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
        line(ui, hit.quantity.label_for(modal), opt(Some(hit.value), hit.quantity.unit_for(modal)));
        if modal {
            // A mode shape is normalised: its displacements have no size, and it has no stress.
            if let Some(d) = r.disp_mm {
                line(ui, "ux / uy / uz (norm)", format!("{} / {} / {}", fmt_value(d[0]), fmt_value(d[1]), fmt_value(d[2])));
            }
            line(ui, "Amplitude", opt(r.disp_mag_mm, ""));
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
        let sf = if headline_safety_factor(st) == HeadlineSafetyFactor::Withheld {
            "withheld".to_owned()
        } else {
            r.safety_factor.map_or_else(|| "—".to_owned(), fmt_value)
        };
        line(ui, "Safety factor", sf);
    });
    if clear {
        st.probe = None;
        st.bump_revision();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_engine::schema::ParamCheck;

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
            st.editing = Some(SetupEdit { study_id: "all".into(), index, item });
            assert!(frame(&mut st, &s).is_empty());
            assert!(st.editing.is_some(), "an open editor stays open until Save or Cancel");
        }

        // An edit pointing past the list (the item was removed elsewhere) is dropped, not shown.
        st.editing = Some(SetupEdit { study_id: "all".into(), index: 99, item: SetupEditItem::Load(load_template(0)) });
        assert!(frame(&mut st, &s).is_empty());
        assert!(st.editing.is_none());

        // The override path renders the presets instead of the CAD line.
        s.execute("sim.study.update", &json!({"id": "all", "use_cad_material": false})).unwrap();
        assert!(frame(&mut st, &s).is_empty());
        assert_eq!(st.yield_pa, Some(250e6));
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
        let mut st = State { open: true, draft_kind: StudyKind::Modal, ..Default::default() };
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

        // Tension only: no positive mode, no frames; the card still draws without panicking.
        let mut st = crate::tests_support::armed_buckling_state(&s, "bk", "Bar", &[], vec![-7.5, -20.0]);
        st.probe_mode = true;
        st.set_anim_playing(true);
        assert!(frame(&mut st, &s).is_empty());
        let mut st = crate::tests_support::armed_buckling_state(&s, "bk", "Bar", &[], Vec::new());
        if let Some(b) = st.last_result.as_mut().and_then(|r| r.summary.buckling.as_mut()) {
            b.conservative_warning.clear();
        }
        assert!(frame(&mut st, &s).is_empty());

        // The new-study row with the Buckling type chosen, and its default name following the type.
        let mut st = State { open: true, draft_kind: StudyKind::Buckling, ..Default::default() };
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
        let both = with_body_added(&single, &live, b);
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
        let picks = study_picks(&study, &picked);
        assert_eq!(picks.refs, vec![r(0, "F3:+y"), r(1, "F3:-y")]);
        assert_eq!(ref_label(&picks.labels, &picks.refs[1]), format!("{} :: F3:-y", b.world_name));
        let manual = tie_from_picks(&study, &picks).unwrap();
        assert_eq!((manual.main, manual.secondary), (vec![r(0, "F3:+y")], vec![r(1, "F3:-y")]));
        assert!(tie_from_picks(&study, &Picks { refs: vec![r(0, "F3:+y")], ..picks.clone() }).is_none(), "one body is no tie");
        st.editing = Some(SetupEdit { study_id: "one".into(), index: 0, item: SetupEditItem::Constraint(study.constraints[0].clone()) });
        assert!(frame(&mut st, &s).is_empty());
        st.editing = None;

        // Per-body results table.
        let mut armed = crate::tests_support::armed_state(&s, "one", &a.world_name);
        armed.tie_suggestions_study = None;
        if let Some(res) = armed.last_result.as_mut() {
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
                })
                .collect();
        }
        armed.rebuild_overlay();
        assert!(frame(&mut armed, &s).is_empty());

        // Dropping body 0 drops what was bound only there and renumbers the rest.
        let fewer = without_body(&study, 0);
        assert_eq!(fewer.bodies.len(), 1);
        assert_eq!(fewer.bodies[0].key, b.key);
        assert!(fewer.constraints.is_empty() && fewer.ties.is_empty());
        assert_eq!(fewer.loads[0].resolved_face_refs(), vec![r(0, "F3:+y")]);
        assert_eq!(fewer.body, b.world_name);
        // Out-of-range removal changes nothing.
        assert_eq!(without_body(&study, 9), study);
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
}
