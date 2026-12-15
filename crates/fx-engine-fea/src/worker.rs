//! Out-of-process `fea-worker` runner and content-addressed sidecar cache.
//!
//! On `wasm32`, process execution is cleanly stubbed out so the crate compiles for the browser build.

use fx_fea_types::{WireJob, WireResultSummary};

/// Environment variable overriding the `fea-worker` binary path.
pub const WORKER_BIN_ENV: &str = "FX_FEA_WORKER_BIN";

/// Environment variable overriding the sidecar cache root directory.
pub const CACHE_DIR_ENV: &str = "FX_FEA_CACHE_DIR";

/// Dedicated Application Support directory name (distinct from stock SolidCraft per `LICENSE-BRAND`).
pub const APP_SUPPORT_DIR_NAME: &str = "SolidCraft-FEA";

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    use fx_fea_types::{PROTOCOL_VERSION, WireJob, WireResultSummary};

    use super::{APP_SUPPORT_DIR_NAME, CACHE_DIR_ENV, WORKER_BIN_ENV};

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

    /// Read a cached summary for `solve_hash`, if present and valid for [`PROTOCOL_VERSION`].
    pub fn read_cached_summary(cache_root: &Path, solve_hash: &str) -> Option<WireResultSummary> {
        let path = cache_root.join("results").join(solve_hash).join("summary.json");
        let bytes = std::fs::read(path).ok()?;
        let summary: WireResultSummary = serde_json::from_slice(&bytes).ok()?;
        (summary.protocol_version == PROTOCOL_VERSION && summary.job_id == solve_hash).then_some(summary)
    }

    /// Write a summary atomically into `<cache_root>/results/<solve_hash>/summary.json`.
    pub fn write_cached_summary(cache_root: &Path, solve_hash: &str, summary: &WireResultSummary) -> Result<(), String> {
        let dir = cache_root.join("results").join(solve_hash);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create cache dir `{}`: {e}", dir.display()))?;
        let bytes = serde_json::to_vec_pretty(summary).map_err(|e| format!("serialize summary: {e}"))?;
        let tmp = dir.join(format!("summary.json.tmp.{}", std::process::id()));
        let dst = dir.join("summary.json");
        std::fs::write(&tmp, bytes).map_err(|e| format!("write cache temp file: {e}"))?;
        std::fs::rename(&tmp, &dst).map_err(|e| format!("commit cache file: {e}"))?;
        Ok(())
    }

    /// Execute `job` by writing an immutable job directory and running `fea-worker run <job_dir>`.
    ///
    /// Keeps the child's stdin pipe open until the child finishes so a crashed parent closes stdin
    /// and triggers the worker's parent-EOF watchdog.
    pub fn invoke_worker(worker_bin: &Path, cache_root: &Path, solve_hash: &str, job: &WireJob) -> Result<WireResultSummary, String> {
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

        // Hold child stdin open while the worker runs so parent death triggers EOF in the worker.
        let stdin_guard = child.stdin.take();
        let output = child.wait_with_output().map_err(|e| format!("waiting for fea-worker: {e}"))?;
        drop(stdin_guard);

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
            return Err(format!("fea-worker exited with {}: {detail}", output.status));
        }

        let summary_path = job_dir.join("results").join("summary.json");
        let summary_bytes = std::fs::read(&summary_path).map_err(|e| format!("read worker output `{}`: {e}", summary_path.display()))?;
        let summary: WireResultSummary = serde_json::from_slice(&summary_bytes).map_err(|e| format!("parse worker summary JSON: {e}"))?;
        if summary.protocol_version != PROTOCOL_VERSION {
            return Err(format!("worker returned protocol_version {}, expected {PROTOCOL_VERSION}", summary.protocol_version));
        }
        Ok(summary)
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

/// Run a [`WireJob`] through the sidecar cache and out-of-process `fea-worker`.
/// Returns `(summary, cached)`.
pub fn execute_job(
    job: &WireJob,
    solve_hash: &str,
    explicit_worker: Option<&str>,
    explicit_cache_dir: Option<&str>,
    bypass_cache: bool,
) -> Result<(WireResultSummary, bool), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir)?;
        if !bypass_cache && let Some(cached) = native::read_cached_summary(&cache_root, solve_hash) {
            return Ok((cached, true));
        }
        let worker_bin = native::find_worker_binary(explicit_worker)
            .ok_or_else(|| format!("fea-worker binary not found (pass `worker_bin`, set `{WORKER_BIN_ENV}`, or put `fea-worker` on PATH)"))?;
        let summary = native::invoke_worker(&worker_bin, &cache_root, solve_hash, job)?;
        let _ = native::write_cached_summary(&cache_root, solve_hash, &summary);
        Ok((summary, false))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (job, solve_hash, explicit_worker, explicit_cache_dir, bypass_cache);
        Err("sim.solve requires the native fea-worker process and is not available in the browser build yet".into())
    }
}
