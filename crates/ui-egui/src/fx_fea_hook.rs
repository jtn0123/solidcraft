//! Minimal thin-seam glue connecting `SolveApp` to `fx-ui-fea`.

use egui::Rect;
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

use crate::SolveApp;

pub(crate) fn is_open(app: &SolveApp) -> bool {
    fx_ui_fea::is_open(&app.plugins.fea)
}

pub(crate) fn set_open(app: &mut SolveApp, visible: Option<bool>) {
    fx_ui_fea::set_open(&mut app.plugins.fea, visible);
}

/// The Simulate tab's buttons for commands that take parameters: each acts through the panel
/// instead of running with none. Returns whether `id` was one of them (`sim.panel` runs as usual).
pub(crate) fn start(app: &mut SolveApp, id: &str) -> bool {
    match id {
        "sim.study.create" => fx_ui_fea::request_new_study(&mut app.plugins.fea),
        "sim.study.list" => fx_ui_fea::set_open(&mut app.plugins.fea, Some(true)),
        // A background solve of the panel's study: the window thread never waits on the worker.
        "sim.solve" => {
            if let Err(why) = fx_ui_fea::solve_selected(&mut app.plugins.fea, &app.session) {
                app.set_status(why, true);
            }
        }
        // A background 3-level mesh study of the panel's study.
        "sim.converge" => {
            if let Err(why) = fx_ui_fea::converge_selected(&mut app.plugins.fea, &app.session) {
                app.set_status(why, true);
            }
        }
        // Exports write the results on screen to the cache's exports folder: no new solve.
        "sim.export.vtu" => {
            let saved = fx_ui_fea::export_vtu_selected(&mut app.plugins.fea);
            report_saved(app, saved);
        }
        "sim.report.html" => {
            let saved = fx_ui_fea::export_report_selected(&mut app.plugins.fea, &app.session);
            report_saved(app, saved);
        }
        "sim.ping" => match app.run(id, serde_json::json!({})) {
            Ok(reply) if reply.get("worker_available").and_then(serde_json::Value::as_bool) == Some(true) => {
                app.set_status("Simulation worker is ready", false);
            }
            Ok(_) => app.set_status("Simulation worker not found", true),
            Err(why) => app.set_status(why, true),
        },
        _ => return false,
    }
    true
}

fn report_saved(app: &mut SolveApp, saved: Result<std::path::PathBuf, String>) {
    match saved {
        Ok(path) => {
            fx_ui_fea::set_open(&mut app.plugins.fea, Some(true));
            app.set_localized_status(crate::tr!("ui.saved_to", path = crate::display_user_path(&path.to_string_lossy())), false);
        }
        Err(why) => app.set_status(why, true),
    }
}

pub(crate) fn load_command_result(app: &mut SolveApp, reply: &serde_json::Value) {
    fx_ui_fea::load_command_result(&mut app.plugins.fea, &app.session, reply);
}

pub(crate) fn load_converge_result(app: &mut SolveApp, reply: &serde_json::Value) {
    fx_ui_fea::load_converge_result(&mut app.plugins.fea, &app.session, reply);
}

pub(crate) fn tick(app: &mut SolveApp, ctx: &egui::Context) {
    fx_ui_fea::tick(&mut app.plugins.fea, &app.session, ctx);
}

pub(crate) fn cancel(app: &mut SolveApp) -> bool {
    fx_ui_fea::cancel(&mut app.plugins.fea)
}

pub(crate) fn show(app: &mut SolveApp, ui: &mut egui::Ui, rect: Rect) {
    // Pins and the probe project through the viewport's one camera; built only when needed.
    let proj = app.plugins.fea.wants_projection().then(|| crate::viewport::projection(app, rect));
    let project = |p: [f32; 3]| proj.as_ref().and_then(|pr| pr.on_screen_at([f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]));
    let pointer_covered = (app.plugins.fea.probe_mode || app.plugins.fea.path_mode)
        && ui.ctx().input(|i| i.pointer.interact_pos()).is_some_and(|p| crate::shell::covered(app, p));
    let actions = fx_ui_fea::show(&mut app.plugins.fea, &app.session, ui, rect, &project, pointer_covered);
    for (cmd_id, params) in actions {
        if let Err(why) = app.run(&cmd_id, params) {
            app.set_status(why, true);
        }
    }
}

pub(crate) fn draw(app: &SolveApp, sc: &mut GpuScene) {
    fx_ui_fea::draw(&app.plugins.fea, sc);
}

pub(crate) fn analysis_mode(app: &SolveApp) -> Option<AnalysisMode> {
    fx_ui_fea::analysis_mode(&app.plugins.fea)
}

pub(crate) fn scene_key(app: &SolveApp) -> Option<u64> {
    fx_ui_fea::scene_key(&app.plugins.fea)
}

pub(crate) fn hides_body(app: &SolveApp, name: &str) -> bool {
    fx_ui_fea::hides_body(&app.plugins.fea, name)
}

/// Hovering `name` lights only its edges while an FEA contour colours its faces.
pub(crate) fn hover_outline_only(app: &SolveApp, name: &str) -> bool {
    fx_ui_fea::hover_outline_only(&app.plugins.fea, name)
}

/// The Simulation card and colour bar, as obstacles the toasts keep clear of.
pub(crate) fn covered_rects(app: &SolveApp) -> Vec<Rect> {
    fx_ui_fea::covered_rects(&app.plugins.fea)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toast in the view's bottom-right corner used to sit under the Simulation card, peeking
    /// out from behind it: the card is an obstacle the toasts now keep clear of, in both places.
    #[test]
    fn toasts_keep_clear_of_the_simulation_card() {
        for place in [crate::viewport::ToastPlace::Corner, crate::viewport::ToastPlace::Centre] {
            let mut h = crate::scenario::Harness::new();
            h.app.home.open = false;
            h.app.preferences.toast_place = place;
            set_open(&mut h.app, Some(true));
            h.frames(2);
            let card = h.app.plugins.fea.panel_rect.expect("the Simulation card is drawn");
            h.app.set_status("Solved", false);
            h.frames(2);
            let toast = crate::scenario::rect_of("toast").expect("the status toast");
            assert!(!toast.intersects(card), "{place:?}: the toast {toast:?} sits under the Simulation card {card:?}");
            assert_eq!(covered_rects(&h.app), vec![card]);
            // Closed, the card no longer moves the toasts.
            set_open(&mut h.app, Some(false));
            h.frames(2);
            assert!(covered_rects(&h.app).is_empty());
        }
    }

    /// SIMULATE follows WELDMENTS: Study opens the Simulation panel, and its buttons for commands
    /// that take parameters act through the panel instead of running with none.
    #[test]
    fn simulate_tab_holds_the_study_commands_and_its_buttons_act_through_the_panel() {
        let specs = solidcraft_engine_app::command_specs();
        let ids = |panel| {
            let (commands, count) = crate::workspace::layout("SIMULATE", panel, &specs).unwrap();
            (commands.iter().map(|c| c.id).collect::<Vec<_>>(), count)
        };
        assert_eq!(ids("STUDY"), (vec!["sim.panel", "sim.study.create", "sim.study.list"], 3));
        assert_eq!(ids("SOLVE"), (vec!["sim.solve", "sim.converge", "sim.ping"], 3));
        assert_eq!(ids("EXPORT"), (vec!["sim.report.html", "sim.export.vtu"], 2));
        assert_eq!(crate::workspace::SPECIALTY_TABS.last().map(|t| t.tab), Some("SIMULATE"));
        assert_eq!(crate::workspace::tab_icon("SIMULATE"), "settings");
        let label = |id| crate::workspace::ribbon_button_label(solidcraft_engine_app::find_command(id).unwrap());
        assert_eq!(
            ["sim.panel", "sim.study.create", "sim.study.list", "sim.solve", "sim.converge", "sim.ping", "sim.report.html", "sim.export.vtu"]
                .map(label),
            ["Simulation", "New Study", "Studies", "Solve", "Mesh Study", "Check Worker", "HTML Report", "Export VTU"]
        );

        let mut h = crate::scenario::Harness::new();
        h.app.run("solid.box", serde_json::json!({"length": 100, "width": 10, "height": 10, "body_name": "Bar"})).unwrap();
        h.app.ui.tab = "SIMULATE".into();
        h.frames(2);
        assert!(crate::scenario::handle_at("toolbar:sim.study.create").is_some(), "New Study is on the ribbon");

        // New Study opens the panel with its name field focused; nothing is created yet.
        h.app.start("sim.study.create");
        assert!(is_open(&h.app) && h.app.plugins.fea.focus_new_study);
        assert_eq!(h.app.run("sim.study.list", serde_json::json!({})).unwrap()["studies"], serde_json::json!([]));
        h.frames(2);
        assert!(!h.app.plugins.fea.focus_new_study, "the panel takes the focus request");

        // Solve with no study explains itself instead of running with no parameters.
        h.app.start("sim.solve");
        let status = h.app.status.clone().unwrap();
        assert!(status.2 && status.0.contains("study"), "{status:?}");

        // So do Mesh Study and the exports: they act on the panel's study and its results.
        for id in ["sim.converge", "sim.export.vtu", "sim.report.html"] {
            h.app.status = None;
            h.app.start(id);
            let status = h.app.status.clone().unwrap();
            assert!(status.2 && (status.0.contains("study") || status.0.contains("Solve")), "{id}: {status:?}");
        }
        assert!(!h.app.plugins.fea.is_running(), "nothing started without a study");

        // Studies keeps the panel open.
        set_open(&mut h.app, Some(false));
        h.app.start("sim.study.list");
        assert!(is_open(&h.app));
    }
}
