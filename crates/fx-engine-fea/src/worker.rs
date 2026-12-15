//! Out-of-process `fea-worker` runner, content-addressed sidecar cache, and non-blocking async
//! solve job handle (`FeaSolveJob`).
//!
//! On `wasm32`, process execution is cleanly stubbed out so the crate compiles for the browser build.

use fx_fea_types::{StalenessKeys, WireJob, WireResultSummary, WireSurfaceField};

/// Environment variable overriding the `fea-worker` binary path.
pub const WORKER_BIN_ENV: &str = "FX_FEA_WORKER_BIN";

/// Environment variable overriding the sidecar cache root directory.
pub const CACHE_DIR_ENV: &str = "FX_FEA_CACHE_DIR";

/// Dedicated Application Support directory name (distinct from stock SolidCraft per `LICENSE-BRAND`).
pub const APP_SUPPORT_DIR_NAME: &str = "SolidCraft-FEA";

/// Outcome of a completed FEA solve (from cache or fresh `fea-worker` run).
#[derive(Debug, Clone)]
pub struct CompletedSolve {
    pub study_id: String,
    pub body: String,
    pub cached: bool,
    pub staleness: StalenessKeys,
    pub inferred_face_warnings: Vec<String>,
    pub summary: WireResultSummary,
    pub surface_field: Option<WireSurfaceField>,
}

/// Non-blocking cancellation handle shared with the worker runner.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub struct CancelHandle {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    child_stdin: std::sync::Arc<std::sync::Mutex<Option<std::process::ChildStdin>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl CancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Request cancellation and immediately close the worker's stdin pipe so its EOF watchdog exits.
    pub fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut guard = self.child_stdin.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.take();
    }

    fn attach_stdin(&self, stdin: Option<std::process::ChildStdin>) {
        let mut guard = self.child_stdin.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() {
            drop(stdin);
        } else {
            *guard = stdin;
        }
    }

    fn detach_stdin(&self) {
        let mut guard = self.child_stdin.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.take();
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Default)]
pub struct CancelHandle;

#[cfg(target_arch = "wasm32")]
impl CancelHandle {
    pub fn new() -> Self {
        Self
    }
    pub fn is_cancelled(&self) -> bool {
        false
    }
    pub fn cancel(&self) {}
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    use fx_fea_types::{PROTOCOL_VERSION, WireJob, WireResultSummary, WireSurfaceField};

    use super::{APP_SUPPORT_DIR_NAME, CACHE_DIR_ENV, CancelHandle, WORKER_BIN_ENV};

    static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

    /// Resolve the sidecar cache root directory (never colliding with stock SolidCraft).
    pub fn resolve_cache_dir(explicit: Option<&str>) -> Result<PathBuf, String> {
        if let Some(dir) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        if let Ok(env_dir) = std::env::var(CACHE_DIR_ENV) {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed));
            }
        }
        #[cfg(target_os = "macos")]
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join("Library").join("Application Support").join(APP_SUPPORT_DIR_NAME).join("cache"));
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
                let trimmed = xdg.trim();
                if !trimmed.is_empty() {
                    return Ok(PathBuf::from(trimmed).join("solidcraft-fea"));
                }
            }
            if let Ok(home) = std::env::var("HOME") {
                let trimmed = home.trim();
                if !trimmed.is_empty() {
                    return Ok(PathBuf::from(trimmed).join(".cache").join("solidcraft-fea"));
                }
            }
        }
        #[cfg(windows)]
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let trimmed = local.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join(APP_SUPPORT_DIR_NAME).join("cache"));
            }
        }
        Ok(std::env::temp_dir().join("solidcraft-fea-cache"))
    }

    /// Locate `fea-worker` executable: explicit param -> `FX_FEA_WORKER_BIN` -> sibling of current exe -> PATH.
    pub fn find_worker_binary(explicit: Option<&str>) -> Option<PathBuf> {
        if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
            return None;
        }
        if let Ok(env_bin) = std::env::var(WORKER_BIN_ENV) {
            let trimmed = env_bin.trim();
            if !trimmed.is_empty() {
                let pb = PathBuf::from(trimmed);
                if pb.is_file() {
                    return Some(pb);
                }
            }
        }
        let exe_name = if cfg!(windows) { "fea-worker.exe" } else { "fea-worker" };
        if let Ok(curr) = std::env::current_exe()
            && let Some(dir) = curr.parent()
        {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            // Dev convenience: check sibling workspace `../fea-worker/target/release/fea-worker`.
            if let Some(parent) = dir.parent().and_then(Path::parent).and_then(Path::parent) {
                let dev_sibling = parent.join("fea-worker").join("target").join("release").join(exe_name);
                if dev_sibling.is_file() {
                    return Some(dev_sibling);
                }
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Read a cached summary (and optional surface field) for `solve_hash`.
    pub fn read_cached(cache_root: &Path, solve_hash: &str) -> Option<(WireResultSummary, Option<WireSurfaceField>)> {
        let dir = cache_root.join("results").join(solve_hash);
        let bytes = std::fs::read(dir.join("summary.json")).ok()?;
        let summary: WireResultSummary = serde_json::from_slice(&bytes).ok()?;
        if summary.protocol_version != PROTOCOL_VERSION || summary.job_id != solve_hash {
            return None;
        }
        let surface_field = summary
            .surface_field_file
            .as_deref()
            .and_then(|rel| std::fs::read(dir.join(rel)).ok())
            .and_then(|b| WireSurfaceField::from_bytes(&b).ok());
        Some((summary, surface_field))
    }

    /// Read only the cached surface field for `solve_hash`, if present.
    pub fn read_cached_surface_field(cache_root: &Path, solve_hash: &str) -> Option<WireSurfaceField> {
        let path = cache_root.join("results").join(solve_hash).join("surface_field.bin");
        let bytes = std::fs::read(path).ok()?;
        WireSurfaceField::from_bytes(&bytes).ok()
    }

    /// Write summary and optional surface field bytes atomically into `<cache_root>/results/<solve_hash>/`.
    pub fn write_cached(cache_root: &Path, solve_hash: &str, summary: &WireResultSummary, surface_field_bytes: Option<&[u8]>) -> Result<(), String> {
        let dir = cache_root.join("results").join(solve_hash);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create cache dir `{}`: {e}", dir.display()))?;
        let pid = std::process::id();
        if let Some(sf_bytes) = surface_field_bytes {
            let sf_tmp = dir.join(format!("surface_field.bin.tmp.{pid}"));
            let sf_dst = dir.join("surface_field.bin");
            std::fs::write(&sf_tmp, sf_bytes).map_err(|e| format!("write cache surface field: {e}"))?;
            std::fs::rename(&sf_tmp, &sf_dst).map_err(|e| format!("commit cache surface field: {e}"))?;
        }
        let bytes = serde_json::to_vec_pretty(summary).map_err(|e| format!("serialize summary: {e}"))?;
        let tmp = dir.join(format!("summary.json.tmp.{pid}"));
        let dst = dir.join("summary.json");
        std::fs::write(&tmp, bytes).map_err(|e| format!("write cache temp file: {e}"))?;
        std::fs::rename(&tmp, &dst).map_err(|e| format!("commit cache file: {e}"))?;
        Ok(())
    }

    /// Execute `job` by writing an immutable job directory and running `fea-worker run <job_dir> --watch-stdin`.
    pub fn invoke_worker(
        worker_bin: &Path,
        cache_root: &Path,
        solve_hash: &str,
        job: &WireJob,
        cancel: Option<&CancelHandle>,
    ) -> Result<(WireResultSummary, Option<WireSurfaceField>, Option<Vec<u8>>), String> {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err("simulation cancelled".into());
        }
        let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let short_hash = solve_hash.get(..16).unwrap_or(solve_hash);
        let job_dir = cache_root.join("jobs").join(format!("{short_hash}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&job_dir).map_err(|e| format!("create job dir `{}`: {e}", job_dir.display()))?;

        let req_bytes = serde_json::to_vec(job).map_err(|e| format!("serialize WireJob: {e}"))?;
        let req_tmp = job_dir.join("request.json.tmp");
        let req_dst = job_dir.join("request.json");
        std::fs::write(&req_tmp, req_bytes).map_err(|e| format!("write request.json: {e}"))?;
        std::fs::rename(&req_tmp, &req_dst).map_err(|e| format!("commit request.json: {e}"))?;

        let mut cmd = Command::new(worker_bin);
        cmd.arg("run").arg(&job_dir).arg("--watch-stdin").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| format!("failed to spawn fea-worker `{}`: {e}", worker_bin.display()))?;

        // Hold child stdin open while the worker runs so parent death or cancellation triggers EOF in the worker.
        let stdin_pipe = child.stdin.take();
        if let Some(handle) = cancel {
            handle.attach_stdin(stdin_pipe);
        }
        let output = child.wait_with_output().map_err(|e| format!("waiting for fea-worker: {e}"))?;
        if let Some(handle) = cancel {
            handle.detach_stdin();
            if handle.is_cancelled() {
                let _ = std::fs::remove_dir_all(&job_dir);
                return Err("simulation cancelled".into());
            }
        }

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
            return Err(format!("fea-worker exited with {}: {detail}", output.status));
        }

        let results_dir = job_dir.join("results");
        let summary_path = results_dir.join("summary.json");
        let summary_bytes = std::fs::read(&summary_path).map_err(|e| format!("read worker output `{}`: {e}", summary_path.display()))?;
        let summary: WireResultSummary = serde_json::from_slice(&summary_bytes).map_err(|e| format!("parse worker summary JSON: {e}"))?;
        if summary.protocol_version != PROTOCOL_VERSION {
            return Err(format!("worker returned protocol_version {}, expected {PROTOCOL_VERSION}", summary.protocol_version));
        }

        let sf_bytes = summary.surface_field_file.as_deref().and_then(|rel| std::fs::read(results_dir.join(rel)).ok());
        let sf = sf_bytes.as_deref().and_then(|b| WireSurfaceField::from_bytes(b).ok());

        let _ = std::fs::remove_dir_all(&job_dir);
        Ok((summary, sf, sf_bytes))
    }
}

/// Probe worker availability and cache directory.
pub fn probe_runtime(explicit_worker: Option<&str>) -> (bool, Option<String>, Option<String>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let worker = native::find_worker_binary(explicit_worker).map(|p| p.to_string_lossy().into_owned());
        let cache = native::resolve_cache_dir(None).ok().map(|p| p.to_string_lossy().into_owned());
        (worker.is_some(), worker, cache)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_worker;
        (false, None, None)
    }
}

/// Load a cached [`WireSurfaceField`] for `solve_hash`, if present on disk.
pub fn load_cached_surface_field(solve_hash: &str, explicit_cache_dir: Option<&str>) -> Option<WireSurfaceField> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).ok()?;
        native::read_cached_surface_field(&cache_root, solve_hash)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (solve_hash, explicit_cache_dir);
        None
    }
}

/// Run a [`WireJob`] through the sidecar cache and out-of-process `fea-worker`.
/// Returns `(summary, surface_field, cached)`.
pub fn execute_job(
    job: &WireJob,
    solve_hash: &str,
    explicit_worker: Option<&str>,
    explicit_cache_dir: Option<&str>,
    bypass_cache: bool,
    cancel: Option<&CancelHandle>,
) -> Result<(WireResultSummary, Option<WireSurfaceField>, bool), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir)?;
        if !bypass_cache && let Some((cached_summary, cached_sf)) = native::read_cached(&cache_root, solve_hash) {
            return Ok((cached_summary, cached_sf, true));
        }
        let worker_bin = native::find_worker_binary(explicit_worker)
            .ok_or_else(|| format!("fea-worker binary not found (pass `worker_bin`, set `{WORKER_BIN_ENV}`, or put `fea-worker` on PATH)"))?;
        let (summary, sf, sf_bytes) = native::invoke_worker(&worker_bin, &cache_root, solve_hash, job, cancel)?;
        let _ = native::write_cached(&cache_root, solve_hash, &summary, sf_bytes.as_deref());
        Ok((summary, sf, false))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (job, solve_hash, explicit_worker, explicit_cache_dir, bypass_cache, cancel);
        Err("sim.solve requires the native fea-worker process and is not available in the browser build yet".into())
    }
}

/// Non-blocking background FEA solve job handle for desktop UI threads.
pub struct FeaSolveJob {
    pub study_id: String,
    cancel: CancelHandle,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<Result<CompletedSolve, String>>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<Result<CompletedSolve, String>>,
}

impl FeaSolveJob {
    /// Spawn a background solve from serialized design JSON and a validated study definition.
    pub fn start(
        doc_json: String,
        study: fx_fea_types::FeaStudy,
        tolerance: solidcraft_exchange::Tolerance,
        worker_bin: Option<String>,
        cache_dir: Option<String>,
        bypass_cache: bool,
    ) -> Self {
        let study_id = study.id.clone();
        let cancel = CancelHandle::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_bg = cancel.clone();
            let _ = std::thread::Builder::new().name("fx-fea-solve".into()).spawn(move || {
                let outcome = crate::run_study_pipeline(
                    &doc_json,
                    &study,
                    tolerance,
                    worker_bin.as_deref(),
                    cache_dir.as_deref(),
                    bypass_cache,
                    Some(&cancel_bg),
                );
                let _ = tx.send(outcome);
            });
            Self { study_id, cancel, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, study, tolerance, worker_bin, cache_dir, bypass_cache);
            Self {
                study_id,
                cancel,
                immediate: Some(Err("sim.solve requires the native fea-worker process and is not available in the browser build yet".into())),
            }
        }
    }

    /// Cancel the running job (closing worker stdin to trigger immediate EOF shutdown).
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<Result<CompletedSolve, String>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("FEA background worker thread terminated unexpectedly".into())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

impl Drop for FeaSolveJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
