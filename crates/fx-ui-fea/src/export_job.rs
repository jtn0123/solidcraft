//! Non-blocking off-thread exports (`.vtu`, sculpted `.stl`, HTML report) from immutable snapshots
//! of the results on screen.
//!
//! Each export captures its snapshot synchronously on the window thread (sharing the displayed
//! [`CompletedSolve`] through `Arc` with zero deep copy of its surface or volume meshes), then
//! generates and atomically publishes the file on a background thread via
//! [`fx_engine_fea::exports::publish`] so default paths never overwrite an earlier design or
//! export. Subsequent edits to the document, study or display state never mutate the in-flight
//! export, and completing an export never disturbs the current UI state.

use std::path::PathBuf;
use std::sync::Arc;

use fx_engine_fea::worker::CompletedSolve;
use fx_fea_types::{ConvergenceReport, FeaStudy, WireMaterial};

/// Upper bound on concurrent background UI exports.
pub const MAX_CONCURRENT_EXPORTS: usize = 8;

/// Which export format a background job is writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Vtu,
    VtuSeries,
    Stl,
    Html,
}

impl ExportKind {
    /// Short progress text shown while this export is running.
    #[must_use]
    pub const fn progress_label(self) -> &'static str {
        match self {
            Self::Vtu => "Exporting .vtu…",
            Self::VtuSeries => "Exporting all frames…",
            Self::Stl => "Exporting sculpted STL…",
            Self::Html => "Exporting HTML report…",
        }
    }
}

/// A finished background export's destination and summary metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportCompletion {
    pub kind: ExportKind,
    pub path: PathBuf,
    /// Triangle count of a sculpted STL export.
    pub triangle_count: Option<usize>,
    /// Solid density threshold of a sculpted STL export.
    pub threshold: Option<f32>,
}

impl ExportCompletion {
    /// Human-readable completion message for the panel notice.
    #[must_use]
    pub fn notice(&self) -> String {
        if let (Some(tris), Some(threshold)) = (self.triangle_count, self.threshold) {
            format!("Saved {} ({tris} triangles, ρ >= {threshold:.2})", self.path.display())
        } else {
            format!("Saved {}", self.path.display())
        }
    }
}

/// Snapshot payload for an HTML report export, boxed inside [`ExportTask::Html`] to keep the
/// enum compact.
pub(crate) struct HtmlExportTask {
    pub(crate) completed: Arc<CompletedSolve>,
    pub(crate) study: FeaStudy,
    pub(crate) material: WireMaterial,
    pub(crate) material_from_cad: bool,
    pub(crate) body_materials: Vec<(String, WireMaterial, bool)>,
    pub(crate) convergence: Option<ConvergenceReport>,
    pub(crate) cache_dir: Option<String>,
}

/// Immutable snapshot handed to the background export thread.
pub(crate) enum ExportTask {
    Vtu {
        completed: Arc<CompletedSolve>,
        selected_frame: usize,
        cache_dir: Option<String>,
    },
    /// Every frame (or mode shape) of a surface result, one `.vtu` each beside a `.pvd` collection.
    VtuSeries {
        completed: Arc<CompletedSolve>,
        cache_dir: Option<String>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Stl {
        completed: Arc<CompletedSolve>,
        threshold: f32,
        cache_dir: Option<String>,
    },
    Html(Box<HtmlExportTask>),
}

impl ExportTask {
    const fn kind(&self) -> ExportKind {
        match self {
            Self::Vtu { .. } => ExportKind::Vtu,
            Self::VtuSeries { .. } => ExportKind::VtuSeries,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stl { .. } => ExportKind::Stl,
            Self::Html { .. } => ExportKind::Html,
        }
    }
}

/// Outcome sent back from the background export thread.
pub type ExportOutcome = Result<ExportCompletion, String>;

/// A running background export of an immutable displayed snapshot.
pub struct FeaExportJob {
    pub kind: ExportKind,
    pub session_uid: Option<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<ExportOutcome>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<ExportOutcome>,
}

impl FeaExportJob {
    /// Spawn a background export for `task`, scoped to `session_uid`.
    #[must_use]
    pub(crate) fn start(task: ExportTask, session_uid: Option<u64>) -> Self {
        let kind = task.kind();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            // A failed spawn drops `tx`, which `try_poll` reports as an unexpected stop.
            let _ = std::thread::Builder::new().name("fx-fea-export".into()).spawn(move || {
                let outcome = run_export(task);
                let _ = tx.send(outcome);
            });
            Self { kind, session_uid, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let outcome = run_export(task);
            Self { kind, session_uid, immediate: Some(outcome) }
        }
    }

    /// Test helper: spawn with a hook that runs on the worker thread before generating or writing.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    #[must_use]
    pub(crate) fn start_with_hook(task: ExportTask, session_uid: Option<u64>, before_work: impl FnOnce() + Send + 'static) -> Self {
        let kind = task.kind();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("fx-fea-export-test".into()).spawn(move || {
            before_work();
            let outcome = run_export(task);
            let _ = tx.send(outcome);
        });
        Self { kind, session_uid, rx }
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<ExportOutcome> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The export stopped unexpectedly".to_owned())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

/// Extract the solved Heaviside projection sharpness `β` carried by a topology optimization
/// summary so crisp STL export inverts the projection using the actual solved sharpness (B4).
#[cfg(any(test, not(target_arch = "wasm32")))]
#[must_use]
pub(crate) fn stl_projection_beta(completed: &CompletedSolve) -> Option<f64> {
    completed.summary.topology.as_ref().and_then(|t| t.projection_beta).filter(|b| b.is_finite() && *b > 0.0)
}

fn run_export(task: ExportTask) -> ExportOutcome {
    match task {
        ExportTask::Vtu { completed, selected_frame, cache_dir } => {
            let field = completed.surface_field.as_ref().ok_or_else(|| "These results carry no surface field to export".to_owned())?;
            let frame = fx_engine_fea::export_vtu::selected_export_frame(&completed.summary, field, selected_frame);
            let text = fx_engine_fea::export_vtu::surface_vtu_string_frame(field, frame)?;
            let path = fx_engine_fea::exports::publish(
                cache_dir.as_deref(),
                None,
                &completed.study_id,
                &completed.staleness.solve_hash,
                "vtu",
                text.as_bytes(),
            )?;
            Ok(ExportCompletion { kind: ExportKind::Vtu, path, triangle_count: None, threshold: None })
        }
        ExportTask::VtuSeries { completed, cache_dir } => {
            let field = completed.surface_field.as_ref().ok_or_else(|| "These results carry no surface field to export".to_owned())?;
            // Stream one frame at a time, like the `sim.export` command, so a long animation never
            // holds every expanded frame in memory at once (G1). The panel's export job has no
            // cancel control, so there is no cancel handle to pass.
            let published = fx_engine_fea::export_vtu::publish_surface_vtu_series(
                field,
                cache_dir.as_deref(),
                None,
                &completed.study_id,
                &completed.staleness.solve_hash,
                None,
            )?;
            Ok(ExportCompletion { kind: ExportKind::VtuSeries, path: published.pvd, triangle_count: None, threshold: None })
        }
        #[cfg(not(target_arch = "wasm32"))]
        ExportTask::Stl { completed, threshold, cache_dir } => {
            let vol = completed
                .volume_field
                .as_deref()
                .ok_or_else(|| "These results carry no volume field to sculpt (solve the study again)".to_owned())?;
            let projection_beta = stl_projection_beta(&completed);
            let (bytes, triangle_count) =
                fx_engine_fea::export_iso::topology_stl_bytes_with_beta(vol, threshold, &completed.study_id, projection_beta)?;
            let path =
                fx_engine_fea::exports::publish(cache_dir.as_deref(), None, &completed.study_id, &completed.staleness.solve_hash, "stl", &bytes)?;
            Ok(ExportCompletion { kind: ExportKind::Stl, path, triangle_count: Some(triangle_count), threshold: Some(threshold) })
        }
        ExportTask::Html(task) => {
            let HtmlExportTask { completed, study, material, material_from_cad, body_materials, convergence, cache_dir } = *task;
            // Probe worker identity off the window thread so the UI never blocks on a subprocess.
            let worker_info = fx_engine_fea::worker::probe_runtime(None).worker_info;
            let input = fx_engine_fea::report_html::HtmlReportInput {
                solidcraft_version: fx_engine_fea::SOLIDCRAFT_VERSION,
                worker_info: worker_info.as_ref(),
                study: &study,
                material: &material,
                material_from_cad,
                completed: completed.as_ref(),
                body_materials: &body_materials,
                convergence: convergence.as_ref(),
                screenshot_png: None,
            };
            let html = fx_engine_fea::report_html::render_html_report(&input);
            let path =
                fx_engine_fea::exports::publish(cache_dir.as_deref(), None, &study.id, &completed.staleness.solve_hash, "html", html.as_bytes())?;
            Ok(ExportCompletion { kind: ExportKind::Html, path, triangle_count: None, threshold: None })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stl_projection_beta_reads_positive_finite_solved_sharpness() {
        let mut completed = crate::tests_support::sample_completed_topology("topo", "Bar");
        assert_eq!(stl_projection_beta(&completed), Some(64.0));
        if let Some(topo) = completed.summary.topology.as_mut() {
            topo.projection_beta = Some(1.0);
        }
        assert_eq!(stl_projection_beta(&completed), Some(1.0));
        for bad in [None, Some(0.0), Some(-2.0), Some(f64::NAN), Some(f64::INFINITY)] {
            if let Some(topo) = completed.summary.topology.as_mut() {
                topo.projection_beta = bad;
            }
            assert_eq!(stl_projection_beta(&completed), None, "{bad:?}");
        }
        completed.summary.topology = None;
        assert_eq!(stl_projection_beta(&completed), None);
    }

    /// G1: the panel's all-frames export streams through the same publisher as the `sim.export`
    /// command, so both write the same files, and each frame is byte for byte the single-frame
    /// `.vtu` text the panel used to build in memory for every frame at once.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn panel_all_frames_export_writes_the_command_paths_files() {
        let mut completed = crate::tests_support::sample_completed_solve("series-g1", "Bar");
        let field = crate::tests_support::sample_drop_field();
        assert!(field.frames.len() > 1, "a multi-frame field");
        completed.surface_field = Some(field.clone());
        let root = std::env::temp_dir().join(format!("fx-ui-series-g1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (panel_cache, command_cache) = (root.join("panel"), root.join("command"));

        let panel =
            run_export(ExportTask::VtuSeries { completed: Arc::new(completed.clone()), cache_dir: panel_cache.to_str().map(str::to_owned) }).unwrap();
        assert_eq!(panel.kind, ExportKind::VtuSeries);
        let command = fx_engine_fea::export_vtu::publish_surface_vtu_series(
            &field,
            command_cache.to_str(),
            None,
            &completed.study_id,
            &completed.staleness.solve_hash,
            None,
        )
        .unwrap();

        let listing = |dir: &std::path::Path| {
            let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        let (panel_dir, command_dir) = (panel.path.parent().unwrap(), command.pvd.parent().unwrap());
        let names = listing(panel_dir);
        assert_eq!(names, listing(command_dir), "same file names");
        assert_eq!(names.len(), field.frames.len() + 1, "one .vtu per frame plus the .pvd: {names:?}");
        for name in &names {
            assert_eq!(std::fs::read(panel_dir.join(name)).unwrap(), std::fs::read(command_dir.join(name)).unwrap(), "{name}");
        }
        let stem = panel.path.file_stem().unwrap().to_string_lossy().into_owned();
        for k in 0..field.frames.len() {
            let expected = fx_engine_fea::export_vtu::surface_vtu_string_frame(&field, fx_engine_fea::export_vtu::VtuFrame::Single(k)).unwrap();
            let written = std::fs::read_to_string(panel_dir.join(format!("{stem}_{k:04}.vtu"))).unwrap();
            assert_eq!(written, expected, "frame {k}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn stl_export_job_uses_solved_projection_beta_for_short_crisp_runs() {
        let mut completed = crate::tests_support::sample_completed_topology("topo-b4", "Bar");
        if let Some(topo) = completed.summary.topology.as_mut() {
            // Short 1-iteration crisp run finished at beta = 1.0 (not beta = 64.0).
            topo.projection_beta = Some(1.0);
        }
        // Filtered densities peaking at 0.55: under beta = 1.0, H_1(0.55) < 0.70 (empty solid at
        // threshold 0.70!), whereas using hardcoded beta = 64 would invert 0.70 down to ~0.5066
        // and spuriously export triangles.
        completed.volume_field = Some(Arc::new(fx_fea_types::WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0, 0.0, 0.01]],
            displacements_m: vec![[0.0; 3]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![fx_fea_types::WireVolumeScalar { name: fx_fea_types::FIELD_DENSITY_FILTERED.into(), values: vec![0.45, 0.55, 0.52, 0.50] }],
        }));
        let err = run_export(ExportTask::Stl { completed: Arc::new(completed), threshold: 0.70, cache_dir: None })
            .expect_err("short crisp run at beta=1 must produce no solid above threshold 0.70");
        assert!(err.contains("no part of the mesh is solid"), "unexpected error: {err}");
    }
}
