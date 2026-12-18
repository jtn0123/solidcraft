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
            let frames = fx_engine_fea::export_vtu::surface_series_texts(field)?;
            let timesteps = fx_engine_fea::export_vtu::series_timesteps(field);
            let published = fx_engine_fea::exports::publish_series(
                cache_dir.as_deref(),
                None,
                &completed.study_id,
                &completed.staleness.solve_hash,
                &frames,
                &timesteps,
            )?;
            Ok(ExportCompletion { kind: ExportKind::VtuSeries, path: published.pvd, triangle_count: None, threshold: None })
        }
        #[cfg(not(target_arch = "wasm32"))]
        ExportTask::Stl { completed, threshold, cache_dir } => {
            let vol = completed
                .volume_field
                .as_deref()
                .ok_or_else(|| "These results carry no volume field to sculpt (solve the study again)".to_owned())?;
            let (bytes, triangle_count) = fx_engine_fea::export_iso::topology_stl_bytes(vol, threshold, &completed.study_id)?;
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
