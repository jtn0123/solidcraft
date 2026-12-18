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
        // Exports snapshot the results on screen and write off the window thread: no new solve.
        "sim.export.vtu" => {
            let started = fx_ui_fea::export_vtu_selected(&mut app.plugins.fea);
            start_export(app, fx_ui_fea::export_job::ExportKind::Vtu, started);
        }
        "sim.report.html" => {
            let started = fx_ui_fea::export_report_selected(&mut app.plugins.fea, &app.session);
            start_export(app, fx_ui_fea::export_job::ExportKind::Html, started);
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

fn start_export(app: &mut SolveApp, kind: fx_ui_fea::export_job::ExportKind, started: Result<(), String>) {
    match started {
        Ok(()) => {
            fx_ui_fea::set_open(&mut app.plugins.fea, Some(true));
            app.set_status(kind.progress_label(), false);
        }
        Err(why) => app.set_status(why, true),
    }
}

fn report_export_outcome(app: &mut SolveApp, outcome: fx_ui_fea::export_job::ExportOutcome) {
    match outcome {
        Ok(done) => {
            let raw = done.path.to_string_lossy();
            let path = crate::display_user_path(&raw);
            if let (Some(tris), Some(threshold)) = (done.triangle_count, done.threshold) {
                app.set_status(format!("Saved {path} ({tris} triangles, ρ >= {threshold:.2})"), false);
            } else {
                app.set_localized_status(crate::tr!("ui.saved_to", path = path), false);
            }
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
    for outcome in app.plugins.fea.take_export_completions() {
        report_export_outcome(app, outcome);
    }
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
        assert_eq!(crate::workspace::tab_icon("SIMULATE"), "iso_analysis");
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

    #[test]
    fn ribbon_exports_run_off_thread_preserve_edits_and_never_overwrite_defaults() {
        let dir = std::env::temp_dir().join(format!("fx-hook-exports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_s = dir.to_string_lossy().into_owned();

        let mut h = crate::scenario::Harness::new();
        h.app.home.open = false;
        h.app.run("solid.box", serde_json::json!({"length": 100, "width": 10, "height": 10, "body_name": "Bar"})).unwrap();
        h.app
            .run(
                "sim.study.create",
                serde_json::json!({"id": "bar", "name": "Original Bracket", "body": "Bar",
                    "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                    "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -100.0]}]}),
            )
            .unwrap();
        h.app.plugins.fea.export_cache_dir = Some(dir_s);

        let make_reply = |solve_hash: &str| {
            serde_json::json!({
                "study_id": "bar",
                "body": "Bar",
                "bodies": ["Bar"],
                "cached": false,
                "staleness": {
                    "geometry_hash": "geo-1",
                    "mesh_hash": "mesh-1",
                    "stiffness_hash": "stiff-1",
                    "solve_hash": solve_hash
                },
                "summary": {
                    "protocol_version": 3,
                    "job_id": solve_hash,
                    "study_id": "bar",
                    "node_count": 10,
                    "element_count": 4,
                    "dof_count": 30,
                    "equation_count": 24,
                    "factor_entries": 100,
                    "mesh_volume_m3": 1e-5,
                    "cad_volume_error_rel": 0.0,
                    "min_scaled_jacobian": 0.7,
                    "straightened_edges": 0,
                    "unsnapped_vertices": 0,
                    "max_displacement_m": 5e-6,
                    "max_von_mises_pa": 12e6,
                    "min_safety_factor": 20.8,
                    "applied_force_n": [0.0, 0.0, -100.0],
                    "reaction_force_n": [0.0, 0.0, 100.0],
                    "equilibrium_error_rel": 1e-12,
                    "strain_energy_j": 1e-4,
                    "mesh_elapsed_ms": 5,
                    "solve_elapsed_ms": 5,
                    "warnings": [],
                    "worker_fingerprint": "p3:test"
                }
            })
        };

        // Arm results via the standard command-result hook and start an HTML export from the ribbon.
        load_command_result(&mut h.app, &make_reply("hook-hash-1"));
        h.app.start("sim.report.html");
        let progress = h.app.status.clone().expect("progress status set immediately");
        assert!(!progress.2 && progress.0.contains("Exporting HTML report"), "{progress:?}");
        assert!(is_open(&h.app));

        // Edit the study immediately after starting the export: snapshot must keep Original Bracket
        // and current state must reflect the edit instead of reverting to UpToDate.
        h.app.run("sim.study.update", serde_json::json!({"id": "bar", "name": "Renamed After Start"})).unwrap();
        for _ in 0..500 {
            h.frames(1);
            if !h.app.plugins.fea.is_exporting() {
                break;
            }
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!h.app.plugins.fea.is_exporting());
        let saved_status = h.app.status.clone().expect("completion status delivered via tick");
        assert!(!saved_status.2 && saved_status.0.contains(".html"), "{saved_status:?}");
        assert_ne!(h.app.plugins.fea.status, fx_ui_fea::ResultStatus::UpToDate, "edited state preserved");

        let exports_dir = dir.join("exports");
        let first_files: Vec<_> = std::fs::read_dir(&exports_dir).unwrap().filter_map(Result::ok).map(|e| e.path()).collect();
        assert_eq!(first_files.len(), 1, "{first_files:?}");
        let first_html = std::fs::read_to_string(&first_files[0]).unwrap();
        assert!(first_html.contains("Original Bracket") && !first_html.contains("Renamed After Start"));

        // Re-arm with a different solve hash for the same study id: second default export must not overwrite.
        load_command_result(&mut h.app, &make_reply("hook-hash-2"));
        h.app.start("sim.report.html");
        for _ in 0..500 {
            h.frames(1);
            if !h.app.plugins.fea.is_exporting() {
                break;
            }
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let mut all_files: Vec<_> = std::fs::read_dir(&exports_dir).unwrap().filter_map(Result::ok).map(|e| e.path()).collect();
        all_files.sort();
        assert_eq!(all_files.len(), 2, "matching study id must produce a second file, not overwrite: {all_files:?}");
        assert_eq!(std::fs::read_to_string(&first_files[0]).unwrap(), first_html, "first report untouched");
        let second_path = all_files.iter().find(|p| *p != &first_files[0]).unwrap();
        assert!(std::fs::read_to_string(second_path).unwrap().contains("Renamed After Start"));

        // Missing surface field for VTU fails immediately with a clear error status.
        h.app.status = None;
        h.app.start("sim.export.vtu");
        let err = h.app.status.clone().expect("error status");
        assert!(err.2 && err.0.contains("surface field"), "{err:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
