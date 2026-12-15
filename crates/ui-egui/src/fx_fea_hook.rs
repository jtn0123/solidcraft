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

pub(crate) fn load_command_result(app: &mut SolveApp, reply: &serde_json::Value) {
    fx_ui_fea::load_command_result(&mut app.plugins.fea, &app.session, reply);
}

pub(crate) fn tick(app: &mut SolveApp, ctx: &egui::Context) {
    fx_ui_fea::tick(&mut app.plugins.fea, &app.session, ctx);
}

pub(crate) fn cancel(app: &mut SolveApp) -> bool {
    fx_ui_fea::cancel(&mut app.plugins.fea)
}

pub(crate) fn show(app: &mut SolveApp, ui: &mut egui::Ui, rect: Rect) {
    let actions = fx_ui_fea::show(&mut app.plugins.fea, &app.session, ui, rect);
    for (cmd_id, params) in actions {
        let _ = app.run(&cmd_id, params);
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
