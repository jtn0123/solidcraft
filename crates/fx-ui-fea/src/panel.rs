//! Floating Simulation (FEA) workspace card rendered through `solidcraft_ui_kit::Container`.

use egui::{Color32, Id, Rect, RichText, Stroke, Vec2, pos2};
use fx_fea_types::{FeaStudy, WireConstraint, WireError, WireErrorCode, WireLoad, WireMaterial, WireMeshSettings};
#[cfg(not(target_arch = "wasm32"))]
use fx_fea_types::WireStage;
use serde_json::{Value, json};
use solidcraft_engine::Session;
use solidcraft_theme::Tokens;
use solidcraft_ui_kit::frame::Side;
use solidcraft_ui_kit::{BackingTooltipExt, Container, Slider, Surface};

use crate::overlay::{BAND_COUNT, ContourStyle, OverlayMesh, ResultQuantity, auto_deform_scale, band_colors, colormap_rgb, quantity_available};
use crate::pins::{ProbeHit, fmt_value, probe_vertex};
use crate::{PickedFace, ResultStatus, State, picked_faces};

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
    let active_yield = st.selected_study_id.as_deref().and_then(|id| studies.iter().find(|s| s.id == id)).and_then(|s| s.material.yield_pa);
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
                                show_solve_bar(st, active, ui, &mut start_solve_study, &mut cancel_solve);
                                show_results_section(st, ui, &mut rebuild_overlay_needed);
                                ui.add_space(t.space_4);
                                show_study_editor(st, active, &picked, ui, &mut actions);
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
        ui.add(egui::TextEdit::singleline(&mut st.draft_study_name).desired_width(120.0).hint_text("Study name"));
        let can_create = !bodies.is_empty() && !st.draft_study_name.trim().is_empty();
        if ui.add_enabled(can_create, egui::Button::new("+ New")).backing_on_hover_text("Create a static FEA study on the active body").clicked() {
            let body = st.draft_body.clone();
            let mat = preset_material(st.draft_material_idx);
            let name = st.draft_study_name.trim().to_owned();
            actions.push((
                "sim.study.create".to_owned(),
                json!({
                    "name": name,
                    "body": body,
                    "material": mat,
                    "mesh": WireMeshSettings::default()
                }),
            ));
        }
    });
    if bodies.len() > 1 {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Body:").size(t.font_small).color(t.text_dim));
            for b in bodies {
                if ui.selectable_label(st.draft_body == *b, b).clicked() {
                    st.draft_body = b.clone();
                }
            }
        });
    }
}

fn show_study_editor(st: &mut State, study: &FeaStudy, picked: &[PickedFace], ui: &mut egui::Ui, actions: &mut Vec<(String, Value)>) {
    let t = Tokens::get();
    ui.separator();

    // Material preset selector
    ui.label(RichText::new("Material").strong().size(t.font_small).color(t.text_dim));
    ui.label(
        RichText::new(format!(
            "{}  (E={:.1} GPa, ν={:.2}{})",
            study.material.name,
            study.material.young_pa * 1e-9,
            study.material.poisson,
            study.material.yield_pa.map(|y| format!(", σy={:.0} MPa", y * 1e-6)).unwrap_or_default()
        ))
        .size(t.font_small)
        .color(t.text),
    );
    ui.horizontal_wrapped(|ui| {
        for (idx, preset) in MATERIAL_PRESETS.iter().enumerate() {
            if ui.selectable_label(study.material.name == preset.label, preset.short).clicked() {
                st.draft_material_idx = idx;
                actions.push((
                    "sim.study.update".to_owned(),
                    json!({
                        "id": study.id,
                        "material": preset_material(idx)
                    }),
                ));
            }
        }
    });

    // Mesh size control
    ui.add_space(t.space_4);
    ui.label(RichText::new("Mesh (Tet10)").strong().size(t.font_small).color(t.text_dim));
    let mut mesh_mm = study.mesh.target_size_m.map_or(0.0, |m| m * 1000.0);
    let slider_opts = Slider { format: format_mm, ..Default::default() };
    let mesh_resp = solidcraft_ui_kit::slider(ui, &mut mesh_mm, 0.0..=25.0, slider_opts);
    if mesh_resp.drag_stopped() || (mesh_resp.changed() && !mesh_resp.dragged()) {
        let target_size_m = (mesh_mm > 0.05).then_some(mesh_mm * 1e-3);
        let mut next_mesh = study.mesh.clone();
        next_mesh.target_size_m = target_size_m;
        actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "mesh": next_mesh})));
    }

    // Shared face picker status
    ui.add_space(t.space_4);
    ui.separator();
    let matching_faces: Vec<&PickedFace> = picked.iter().filter(|f| f.body == study.body).collect();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Boundary Conditions & Loads").strong().size(t.font_small).color(t.text_dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.checkbox(&mut st.show_glyphs, "Show").backing_on_hover_text("Show supports and loads in the 3D view").changed() {
                st.bump_revision();
            }
        });
    });
    if matching_faces.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(format!("Pick face(s) on `{}` in the 3D viewport to bind supports or loads.", study.body))
                    .size(t.font_small)
                    .color(t.text_dim),
            )
            .wrap(),
        );
    } else {
        let summary: Vec<String> =
            matching_faces.iter().map(|f| if f.inferred { format!("{} (inferred)", f.face_name) } else { f.face_name.clone() }).collect();
        ui.add(egui::Label::new(RichText::new(format!("Selected: {}", summary.join(", "))).size(t.font_small).color(t.accent)).wrap());
    }

    let face_names: Vec<String> = matching_faces.iter().map(|f| f.face_name.clone()).collect();
    let has_picks = !face_names.is_empty();

    // Quick binding actions
    ui.horizontal(|ui| {
        if ui.add_enabled(has_picks, egui::Button::new("+ Fixed Support")).backing_on_hover_text("Fix XYZ displacement on selected faces").clicked() {
            let mut next = study.constraints.clone();
            next.push(WireConstraint::Fixed { name: format!("Fixed {}", next.len() + 1), face_names: face_names.clone() });
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
        }
        let has_gravity = study.loads.iter().any(|l| matches!(l, WireLoad::Gravity { .. }));
        let grav_label = if has_gravity { "- Gravity" } else { "+ Gravity" };
        if ui.button(grav_label).backing_on_hover_text("Toggle -9.80665 m/s² Z gravity load").clicked() {
            let mut next = study.loads.clone();
            if has_gravity {
                next.retain(|l| !matches!(l, WireLoad::Gravity { .. }));
            } else {
                next.push(WireLoad::Gravity { name: "Gravity".to_owned(), acceleration_m_s2: [0.0, 0.0, -9.80665] });
            }
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
        }
    });

    // Force input row
    ui.horizontal(|ui| {
        ui.label(RichText::new("F (N):").size(t.font_small).color(t.text_dim));
        ui.add(egui::DragValue::new(&mut st.draft_force_n[0]).speed(10.0).prefix("X:"));
        ui.add(egui::DragValue::new(&mut st.draft_force_n[1]).speed(10.0).prefix("Y:"));
        ui.add(egui::DragValue::new(&mut st.draft_force_n[2]).speed(10.0).prefix("Z:"));
        if ui
            .add_enabled(has_picks, egui::Button::new("+ Force"))
            .backing_on_hover_text("Apply total force vector distributed across selected faces")
            .clicked()
        {
            let mut next = study.loads.clone();
            next.push(WireLoad::ForceOnFaces {
                name: format!("Force {}", next.len() + 1),
                face_names: face_names.clone(),
                force_n: st.draft_force_n,
            });
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
        }
    });

    // Pressure input row
    ui.horizontal(|ui| {
        ui.label(RichText::new("P (MPa):").size(t.font_small).color(t.text_dim));
        ui.add(egui::DragValue::new(&mut st.draft_pressure_mpa).speed(0.5));
        if ui
            .add_enabled(has_picks, egui::Button::new("+ Pressure"))
            .backing_on_hover_text("Apply uniform normal pressure on selected faces")
            .clicked()
        {
            let mut next = study.loads.clone();
            next.push(WireLoad::Pressure { name: format!("Pressure {}", next.len() + 1), face_names, pressure_pa: st.draft_pressure_mpa * 1e6 });
            actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
        }
    });

    // Existing constraints list
    if !study.constraints.is_empty() {
        ui.add_space(t.space_4);
        let mut remove_idx: Option<usize> = None;
        for (i, c) in study.constraints.iter().enumerate() {
            let desc = match c {
                WireConstraint::Fixed { name, face_names } => format!("Fixed `{name}`: {}", face_names.join(", ")),
                WireConstraint::Displacement { name, face_names, .. } => format!("Disp `{name}`: {}", face_names.join(", ")),
            };
            let row = ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(desc).size(t.font_small).color(t.text)).wrap());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        remove_idx = Some(i);
                    }
                });
            });
            if row.response.contains_pointer() {
                st.hovered_bc_idx = Some(i);
            }
        }
        if let Some(idx) = remove_idx {
            let mut next = study.constraints.clone();
            if idx < next.len() {
                next.remove(idx);
                actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "constraints": next})));
            }
        }
    }

    // Existing loads list
    if !study.loads.is_empty() {
        let mut remove_idx: Option<usize> = None;
        for (i, load) in study.loads.iter().enumerate() {
            let desc = match load {
                WireLoad::ForceOnFaces { name, face_names, force_n } => {
                    format!("Force `{name}` [{:.0},{:.0},{:.0}] N: {}", force_n[0], force_n[1], force_n[2], face_names.join(", "))
                }
                WireLoad::Pressure { name, face_names, pressure_pa } => {
                    format!("Pressure `{name}` {:.2} MPa: {}", pressure_pa * 1e-6, face_names.join(", "))
                }
                WireLoad::Gravity { name, .. } => format!("Gravity `{name}`"),
            };
            let row = ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(desc).size(t.font_small).color(t.text)).wrap());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        remove_idx = Some(i);
                    }
                });
            });
            if row.response.contains_pointer() {
                st.hovered_load_idx = Some(i);
            }
        }
        if let Some(idx) = remove_idx {
            let mut next = study.loads.clone();
            if idx < next.len() {
                next.remove(idx);
                actions.push(("sim.study.update".to_owned(), json!({"id": study.id, "loads": next})));
            }
        }
    }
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
        egui::Frame::new()
            .fill(bg)
            .corner_radius(t.radius_sm)
            .inner_margin(egui::Margin::symmetric(6, 2))
            .show(ui, |ui| {
                ui.label(RichText::new(label).size(t.font_badge).strong().color(fg));
            });
    }
}

fn show_solve_bar(st: &State, study: &FeaStudy, ui: &mut egui::Ui, start_solve_study: &mut Option<FeaStudy>, cancel_solve: &mut bool) {
    let t = Tokens::get();
    ui.separator();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (st, study, start_solve_study, cancel_solve);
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
            let ready = !study.constraints.is_empty() && !study.loads.is_empty();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Solve Study"))
                    .backing_on_hover_text("Mesh and run linear static FEA in fea-worker")
                    .clicked()
                {
                    *start_solve_study = Some(study.clone());
                }
                if !ready {
                    ui.label(RichText::new("Add >=1 support & >=1 load").size(t.font_small).color(t.text_dim));
                }
            });
        }
    }
}

fn draw_structured_error(ui: &mut egui::Ui, message: &str, wire_error: Option<&WireError>) {
    let t = Tokens::get();
    ui.add_space(t.space_4);
    egui::Frame::new()
        .fill(t.form_error_fill)
        .stroke(Stroke::new(1.0, t.form_error))
        .corner_radius(t.radius_sm)
        .inner_margin(t.space_6)
        .show(ui, |ui| {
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
        });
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
    ui.label(
        RichText::new(format!(
            "Peak von Mises (nodal avg): {:.3} MPa{}",
            sum.max_von_mises_pa * 1e-6,
            sum.min_safety_factor.map(|sf| format!("  (SF {:.2})", sf)).unwrap_or_default()
        ))
        .size(t.font_small)
        .color(value_color),
    );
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

    if is_up_to_date && let Some(sf) = &res.surface_field {
        ui.add_space(t.space_4);
        show_view_toggles(st, ui);
        if st.show_overlay {
            ui.add_space(t.space_2);
            ui.horizontal_wrapped(|ui| {
                for q in ResultQuantity::ALL {
                    let available = quantity_available(sf, q);
                    let chip = ui.add_enabled(available, egui::Button::selectable(st.quantity == q, q.short_label()));
                    let chip = if available { chip.backing_on_hover_text(q.label()) } else { chip.backing_on_hover_text("Not in these results") };
                    if chip.clicked() && st.quantity != q {
                        st.quantity = q;
                        st.range_override = None;
                        *rebuild_overlay_needed = true;
                    }
                }
            });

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
    let unit = overlay.quantity.unit();
    ui.add_space(t.space_2);
    ui.label(RichText::new(format!("{} ({unit})", overlay.quantity.label())).size(t.font_small).color(t.text));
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
    let mut clear = false;
    ui.add_space(t.space_4);
    egui::Frame::new()
        .fill(t.panel_header)
        .stroke(Stroke::new(1.0, t.accent))
        .corner_radius(t.radius_sm)
        .inner_margin(t.space_6)
        .show(ui, |ui| {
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
            let opt = |v: Option<f32>, unit: &str| v.map_or_else(|| "—".to_owned(), |v| format!("{} {unit}", fmt_value(v)));
            line(ui, hit.quantity.label(), format!("{} {}", fmt_value(hit.value), hit.quantity.unit()));
            line(ui, "von Mises (avg)", opt(r.von_mises_avg_mpa, "MPa"));
            line(ui, "von Mises (unavg)", opt(r.von_mises_unavg_mpa, "MPa"));
            if let Some(d) = r.disp_mm {
                line(ui, "ux / uy / uz", format!("{} / {} / {} mm", fmt_value(d[0]), fmt_value(d[1]), fmt_value(d[2])));
            }
            line(ui, "|u|", opt(r.disp_mag_mm, "mm"));
            line(ui, "σ1", opt(r.principal_max_mpa, "MPa"));
            line(ui, "σ3", opt(r.principal_min_mpa, "MPa"));
            line(ui, "Safety factor", r.safety_factor.map_or_else(|| "—".to_owned(), fmt_value));
        });
    if clear {
        st.probe = None;
        st.bump_revision();
    }
}
