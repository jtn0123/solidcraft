//! Out-of-process `fea-worker` runner, content-addressed sidecar cache, non-blocking async
//! solve job handle (`FeaSolveJob`), off-thread staleness / BC check job (`FeaCheckJob`), and
//! off-thread bonded-tie suggestion job (`FeaSuggestJob`).
//!
//! On `wasm32`, process execution and background threads are cleanly stubbed out so the crate
//! compiles for the browser build.

use std::fmt;
use std::sync::Arc;

use fx_fea_types::{
    StalenessKeys, WireAnalysisType, WireError, WireErrorCode, WireJob, WireProgress, WireResultSummary, WireSuggestTiesRequest, WireSurfaceField,
    WireTieSuggestion, WireVolumeField, WireWorkerInfo,
};

/// Environment variable overriding the `fea-worker` binary path.
pub const WORKER_BIN_ENV: &str = "FX_FEA_WORKER_BIN";

/// Environment variable overriding the sidecar cache root directory.
pub const CACHE_DIR_ENV: &str = "FX_FEA_CACHE_DIR";

/// Dedicated Application Support directory name (distinct from stock SolidCraft per `LICENSE-BRAND`).
pub const APP_SUPPORT_DIR_NAME: &str = "SolidCraft-FEA";

/// Maximum number of cached solve directories retained under `<cache_root>/results/`.
pub const MAX_CACHE_ENTRIES: usize = 64;

/// Maximum total byte footprint retained under `<cache_root>/results/` (512 MiB).
pub const MAX_CACHE_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum age in seconds for orphaned temporary job directories under `<cache_root>/jobs/`.
#[cfg(not(target_arch = "wasm32"))]
const ORPHAN_JOB_AGE_SECS: u64 = 3600;

/// Outcome of a completed FEA solve (from cache or fresh `fea-worker` run).
#[derive(Debug, Clone)]
pub struct CompletedSolve {
    pub study_id: String,
    /// The (first) solved body's world name.
    pub body: String,
    /// Every solved body's world name, in study order (one entry for a single-body study).
    pub bodies: Vec<String>,
    pub cached: bool,
    pub staleness: StalenessKeys,
    pub inferred_face_warnings: Vec<String>,
    pub summary: WireResultSummary,
    pub surface_field: Option<WireSurfaceField>,
    /// The solved volume mesh with nodal results (`volume_field.bin`, `FXVF` v1) for filled
    /// section cuts; `None` for a worker or cache entry without one.
    pub volume_field: Option<Arc<WireVolumeField>>,
}

/// Structured solve failure preserving `results/error.json` when emitted by `fea-worker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolveFailure {
    pub message: String,
    pub wire_error: Option<Box<WireError>>,
}

impl SolveFailure {
    #[must_use]
    pub fn plain(message: impl Into<String>) -> Self {
        Self { message: message.into(), wire_error: None }
    }

    #[must_use]
    pub fn from_wire(err: WireError) -> Self {
        let message = err.message.clone();
        Self { message, wire_error: Some(Box::new(err)) }
    }

    #[must_use]
    pub fn cancelled() -> Self {
        Self { message: "simulation cancelled".into(), wire_error: None }
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.wire_error.as_deref().is_some_and(|e| e.code == WireErrorCode::Cancelled) || self.message == "simulation cancelled"
    }
}

/// What to try when a CFD airflow solve does not converge.
pub const CFD_NOT_CONVERGED_HINT: &str = "Try a smaller cell size or lower inlet speed.";

/// Settings only a nonlinear static study has: a hint naming them is the worker's generic
/// "step did not converge" advice, which fits no other analysis.
const NONLINEAR_SETTING_NAMES: [&str; 2] = ["initial_increment", "line_search"];

/// `err` with its hint fitted to `analysis`: the worker attaches its nonlinear static advice
/// (a smaller `initial_increment`, `line_search`) to every solver that does not converge, so on
/// any other analysis that advice goes; a CFD airflow solve gets its own hint instead. Any other
/// hint (the worker's own CFD advice among them) stays.
#[must_use]
pub fn scope_error_hint(mut err: WireError, analysis: &WireAnalysisType) -> WireError {
    if matches!(analysis, WireAnalysisType::NonlinearStatic { .. }) {
        return err;
    }
    let structural = err.hint.as_deref().is_some_and(|h| NONLINEAR_SETTING_NAMES.iter().any(|name| h.contains(name)));
    if structural {
        err.hint = matches!(analysis, WireAnalysisType::CfdFlow { .. }).then(|| CFD_NOT_CONVERGED_HINT.to_owned());
    }
    err
}

impl fmt::Display for SolveFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(we) = &self.wire_error {
            write!(f, "{}", we.message)?;
            if !we.free_motions.is_empty() {
                write!(f, " (free motions: {})", we.free_motions.join(", "))?;
            }
            if let Some(hint) = &we.hint {
                write!(f, " — {hint}")?;
            }
            Ok(())
        } else {
            f.write_str(&self.message)
        }
    }
}

impl From<String> for SolveFailure {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

/// Runtime probe report for `sim.ping`.
#[derive(Debug, Clone)]
pub struct RuntimeProbe {
    pub worker_available: bool,
    pub worker_path: Option<String>,
    pub worker_info: Option<WireWorkerInfo>,
    pub cache_dir: Option<String>,
}

/// Outcome of an off-thread staleness and boundary-condition check ([`FeaCheckJob`]).
#[derive(Debug, Clone)]
pub enum CheckOutcome {
    CacheHit(Box<CompletedSolve>),
    Stale { keys: StalenessKeys },
    BrokenBc { missing_faces: Vec<String> },
    BrokenBody,
    Error(String),
}

/// One mesh level of a multi-solve run (a convergence study): progress reads are labelled with
/// it and their fractions mapped into the whole run.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq)]
struct ProgressLevel {
    label: String,
    index: usize,
    count: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl ProgressLevel {
    fn apply(&self, mut progress: WireProgress) -> WireProgress {
        let count = self.count.max(1) as f32;
        let inner = progress.fraction.filter(|f| f.is_finite()).map_or(0.0, |f| f.clamp(0.0, 1.0));
        progress.fraction = Some(((self.index as f32 + inner) / count).clamp(0.0, 1.0));
        progress.message = if progress.message.trim().is_empty() { self.label.clone() } else { format!("{}: {}", self.label, progress.message) };
        progress
    }
}

/// Thread-safe latest-stage progress slot shared between the runner thread and [`FeaSolveJob`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub struct ProgressSlot {
    inner: std::sync::Arc<std::sync::Mutex<Option<WireProgress>>>,
    level: std::sync::Arc<std::sync::Mutex<Option<ProgressLevel>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ProgressSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, progress: WireProgress) {
        let level = self.level.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let progress = match level {
            Some(level) => level.apply(progress),
            None => progress,
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(progress);
    }

    /// Label every later progress report with mesh level `index` of `count` (`Coarse (1/3)`), and
    /// map its fraction into the whole run; `None` clears the level.
    pub fn set_level(&self, level: Option<(&str, usize, usize)>) {
        let level = level.map(|(label, index, count)| ProgressLevel { label: label.to_owned(), index, count });
        let mut guard = self.level.lock().unwrap_or_else(|e| e.into_inner());
        *guard = level;
    }

    #[must_use]
    pub fn get(&self) -> Option<WireProgress> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Default)]
pub struct ProgressSlot;

#[cfg(target_arch = "wasm32")]
impl ProgressSlot {
    pub fn new() -> Self {
        Self
    }

    pub fn set(&self, _progress: WireProgress) {}

    pub fn set_level(&self, _level: Option<(&str, usize, usize)>) {}

    #[must_use]
    pub fn get(&self) -> Option<WireProgress> {
        None
    }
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
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, SystemTime};

    use fx_fea_types::{
        PROTOCOL_VERSION, WireError, WireErrorCode, WireJob, WireProgress, WireResultSummary, WireSuggestTiesRequest, WireSuggestTiesResponse,
        WireSurfaceField, WireVolumeField, WireWorkerInfo,
    };

    use super::{CACHE_DIR_ENV, CancelHandle, MAX_CACHE_BYTES, MAX_CACHE_ENTRIES, ORPHAN_JOB_AGE_SECS, ProgressSlot, SolveFailure, WORKER_BIN_ENV};

    static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

    /// What to do about a worker in another protocol version (or one that refuses a job field).
    pub(crate) const UPDATE_WORKER_HINT: &str =
        "Update fea-worker to the release that matches this SolidCraft FEA (or rebuild it from source), so both speak the same wire protocol";

    type WorkerInfoCache = HashMap<(PathBuf, Option<SystemTime>), WireWorkerInfo>;
    static WORKER_INFO_CACHE: OnceLock<Mutex<WorkerInfoCache>> = OnceLock::new();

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
                return Ok(PathBuf::from(trimmed).join("Library").join("Application Support").join(super::APP_SUPPORT_DIR_NAME).join("cache"));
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
                return Ok(PathBuf::from(trimmed).join(super::APP_SUPPORT_DIR_NAME).join("cache"));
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

    /// Query `<worker_bin> version --json`, validate `protocol_version == PROTOCOL_VERSION`, and
    /// cache the verified [`WireWorkerInfo`] per `(path, mtime)` so repeated calls cost zero spawns.
    pub fn probe_worker_info(worker_bin: &Path) -> Result<WireWorkerInfo, String> {
        let mtime = std::fs::metadata(worker_bin).and_then(|m| m.modified()).ok();
        let key = (worker_bin.to_path_buf(), mtime);
        let cache = WORKER_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(&key) {
                return Ok(cached.clone());
            }
        }

        let output = Command::new(worker_bin)
            .arg("version")
            .arg("--json")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("failed to run `{}` version --json: {e}", worker_bin.display()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            return Err(format!(
                "fea-worker `{}` failed `version --json` ({}){}",
                worker_bin.display(),
                output.status,
                if detail.is_empty() { String::new() } else { format!(": {detail}") }
            ));
        }

        let info: WireWorkerInfo =
            serde_json::from_slice(&output.stdout).map_err(|e| format!("failed to parse `fea-worker version --json` output: {e}"))?;
        if info.protocol_version != PROTOCOL_VERSION {
            return Err(format!(
                "fea-worker protocol mismatch: worker reports protocol_version {}, expected {PROTOCOL_VERSION} (update fea-worker to the release that matches this SolidCraft FEA)",
                info.protocol_version
            ));
        }

        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, info.clone());
        Ok(info)
    }

    /// Read a cached summary (and optional surface field) for `solve_hash`. A damaged entry (a
    /// summary that does not parse, or names a surface field that is missing or does not decode)
    /// is a miss, so the study solves again rather than showing a result without its contours.
    pub fn read_cached(cache_root: &Path, solve_hash: &str) -> Option<(WireResultSummary, Option<WireSurfaceField>)> {
        let dir = cache_root.join("results").join(solve_hash);
        let bytes = std::fs::read(dir.join("summary.json")).ok()?;
        let summary: WireResultSummary = serde_json::from_slice(&bytes).ok()?;
        if summary.protocol_version != PROTOCOL_VERSION || summary.job_id != solve_hash {
            return None;
        }
        let surface_field = match summary.surface_field_file.as_deref() {
            Some(rel) => Some(WireSurfaceField::from_bytes(&std::fs::read(dir.join(rel)).ok()?).ok()?),
            None => None,
        };
        Some((summary, surface_field))
    }

    /// Read only the cached surface field for `solve_hash`, if present.
    pub fn read_cached_surface_field(cache_root: &Path, solve_hash: &str) -> Option<WireSurfaceField> {
        let path = cache_root.join("results").join(solve_hash).join("surface_field.bin");
        let bytes = std::fs::read(path).ok()?;
        WireSurfaceField::from_bytes(&bytes).ok()
    }

    /// File name of the volume mesh kept in a result's cache entry.
    pub const VOLUME_VTU_NAME: &str = "mesh.vtu";

    /// File name of the volume result field (`FXVF` v1) kept in a result's cache entry.
    pub const VOLUME_FIELD_NAME: &str = "volume_field.bin";

    /// Read the cached volume result field for `solve_hash`, if one was kept and decodes cleanly
    /// (an older cache entry without one, or a damaged file, is `None`).
    pub fn read_cached_volume_field(cache_root: &Path, solve_hash: &str) -> Option<WireVolumeField> {
        let bytes = std::fs::read(cache_root.join("results").join(solve_hash).join(VOLUME_FIELD_NAME)).ok()?;
        WireVolumeField::from_bytes(&bytes).ok()
    }

    /// Move the worker's volume mesh `results_dir/rel` into `<cache_root>/results/<solve_hash>/mesh.vtu`
    /// (copying when a rename crosses file systems). A name that leaves the results dir is ignored.
    fn keep_volume_vtu(cache_root: &Path, solve_hash: &str, results_dir: &Path, rel: &str) {
        keep_result_file(cache_root, solve_hash, results_dir, rel, VOLUME_VTU_NAME);
    }

    /// Move the worker's result file `results_dir/rel` into `<cache_root>/results/<solve_hash>/<name>`
    /// (copying when a rename crosses file systems). A name that leaves the results dir is ignored.
    fn keep_result_file(cache_root: &Path, solve_hash: &str, results_dir: &Path, rel: &str, name: &str) {
        let rel_path = Path::new(rel);
        let plain = rel_path.components().all(|c| matches!(c, std::path::Component::Normal(_)));
        if !plain || rel.trim().is_empty() {
            return;
        }
        let src = results_dir.join(rel_path);
        let dir = cache_root.join("results").join(solve_hash);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let dst = dir.join(name);
        if std::fs::rename(&src, &dst).is_err() {
            let _ = std::fs::copy(&src, &dst);
        }
    }

    /// The cached volume mesh for `solve_hash`, if one was exported.
    pub fn cached_volume_vtu(cache_root: &Path, solve_hash: &str) -> Option<PathBuf> {
        let path = cache_root.join("results").join(solve_hash).join(VOLUME_VTU_NAME);
        path.is_file().then_some(path)
    }

    /// Write summary and optional surface field bytes atomically into `<cache_root>/results/<solve_hash>/`,
    /// then prune oldest cache entries beyond caps and orphaned job directories older than 1 hour.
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

        evict_cache_with_limits(cache_root, solve_hash, MAX_CACHE_ENTRIES, MAX_CACHE_BYTES, Duration::from_secs(ORPHAN_JOB_AGE_SECS));
        Ok(())
    }

    fn dir_bytes_and_mtime(path: &Path) -> (u64, SystemTime) {
        let mut total = 0u64;
        let mut newest = std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        if let Ok(rd) = std::fs::read_dir(path) {
            for entry in rd.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(m) = meta.modified()
                        && m > newest
                    {
                        newest = m;
                    }
                    if meta.is_file() {
                        total = total.saturating_add(meta.len());
                    } else if meta.is_dir() {
                        let (sub_bytes, sub_mtime) = dir_bytes_and_mtime(&entry.path());
                        total = total.saturating_add(sub_bytes);
                        if sub_mtime > newest {
                            newest = sub_mtime;
                        }
                    }
                }
            }
        }
        (total, newest)
    }

    /// File that marks a folder as this cache's root. Eviction deletes nothing in a folder
    /// without it, so a `cache_dir` pointed at someone's project never loses their files.
    pub(super) const CACHE_MARKER: &str = ".solidcraft-fea-cache";

    /// Make `cache_root` a cache by writing [`CACHE_MARKER`] into it, when it is new, empty, or
    /// holds only this cache's own `results/`, `jobs/` and `exports/` (a cache from before the
    /// marker).
    /// Any other folder stays unmarked, and eviction then leaves it alone. Returns whether the
    /// root is marked.
    pub(super) fn claim_cache_root(cache_root: &Path) -> bool {
        let marker = cache_root.join(CACHE_MARKER);
        if marker.is_file() {
            return true;
        }
        let only_ours = match std::fs::read_dir(cache_root) {
            Ok(rd) => rd.flatten().all(|e| matches!(e.file_name().to_str(), Some("results" | "jobs" | "exports"))),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        only_ours
            && std::fs::create_dir_all(cache_root).is_ok()
            && std::fs::write(&marker, "SolidCraft FEA result cache: entries here are deleted when the cache is full.\n").is_ok()
    }

    /// A result entry's name: a solve hash, 64 lowercase hex digits.
    pub(super) fn is_solve_hash_name(name: &str) -> bool {
        name.len() == 64 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// A job folder's name as [`invoke_worker`] (`<hash16>-<pid>-<seq>`) or
    /// [`invoke_suggest_ties`] (`suggest-<pid>-<seq>`) makes it.
    pub(super) fn is_job_dir_name(name: &str) -> bool {
        let mut parts = name.split('-');
        let (Some(head), Some(pid), Some(seq), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let head_ok = head == "suggest" || (head.len() == 16 && head.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        head_ok && number(pid) && number(seq)
    }

    /// Delete the oldest result entries beyond `max_entries` / `max_bytes` (never `keep_hash`)
    /// and job folders older than `orphan_job_age`. Only in a root with [`CACHE_MARKER`], and
    /// only entries whose names have the shape this cache gives them.
    pub(super) fn evict_cache_with_limits(cache_root: &Path, keep_hash: &str, max_entries: usize, max_bytes: u64, orphan_job_age: Duration) {
        if !cache_root.join(CACHE_MARKER).is_file() {
            return;
        }
        let results_dir = cache_root.join("results");
        if let Ok(rd) = std::fs::read_dir(&results_dir) {
            let mut entries: Vec<(PathBuf, String, SystemTime, u64)> = Vec::new();
            let mut total_bytes = 0u64;
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_solve_hash_name(&name) || !path.is_dir() {
                    continue;
                }
                let (bytes, mtime) = dir_bytes_and_mtime(&path);
                total_bytes = total_bytes.saturating_add(bytes);
                entries.push((path, name, mtime, bytes));
            }
            let mut total_entries = entries.len();
            if total_entries > max_entries || total_bytes > max_bytes {
                // Sort oldest mtime first (tie-break by name for determinism).
                entries.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.1.cmp(&b.1)));
                for (path, name, _mtime, bytes) in entries {
                    if total_entries <= max_entries && total_bytes <= max_bytes {
                        break;
                    }
                    if name == keep_hash {
                        continue;
                    }
                    if std::fs::remove_dir_all(&path).is_ok() {
                        total_entries = total_entries.saturating_sub(1);
                        total_bytes = total_bytes.saturating_sub(bytes);
                    }
                }
            }
        }

        let jobs_dir = cache_root.join("jobs");
        let now = SystemTime::now();
        if let Ok(rd) = std::fs::read_dir(&jobs_dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !is_job_dir_name(&entry.file_name().to_string_lossy()) || !path.is_dir() {
                    continue;
                }
                let (_, mtime) = dir_bytes_and_mtime(&path);
                let is_old = now.duration_since(mtime).is_ok_and(|age| age >= orphan_job_age);
                if is_old {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
    }

    /// Execute `job` by writing an immutable job directory and running `fea-worker run <job_dir> --watch-stdin`.
    pub fn invoke_worker(
        worker_bin: &Path,
        cache_root: &Path,
        solve_hash: &str,
        job: &WireJob,
        cancel: Option<&CancelHandle>,
        progress: Option<&ProgressSlot>,
    ) -> Result<(WireResultSummary, Option<WireSurfaceField>, Option<Vec<u8>>), SolveFailure> {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err(SolveFailure::cancelled());
        }
        claim_cache_root(cache_root);
        let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let short_hash = solve_hash.get(..16).unwrap_or(solve_hash);
        let job_dir = cache_root.join("jobs").join(format!("{short_hash}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&job_dir).map_err(|e| SolveFailure::plain(format!("create job dir `{}`: {e}", job_dir.display())))?;

        let req_bytes = serde_json::to_vec(job).map_err(|e| SolveFailure::plain(format!("serialize WireJob: {e}")))?;
        let req_tmp = job_dir.join("request.json.tmp");
        let req_dst = job_dir.join("request.json");
        std::fs::write(&req_tmp, req_bytes).map_err(|e| SolveFailure::plain(format!("write request.json: {e}")))?;
        std::fs::rename(&req_tmp, &req_dst).map_err(|e| SolveFailure::plain(format!("commit request.json: {e}")))?;

        let mut cmd = Command::new(worker_bin);
        cmd.arg("run").arg(&job_dir).arg("--watch-stdin").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("failed to spawn fea-worker `{}`: {e}", worker_bin.display()))
        })?;

        // Hold child stdin open while the worker runs so parent death or cancellation triggers EOF in the worker.
        let stdin_pipe = child.stdin.take();
        let _stdin_keepalive = if let Some(handle) = cancel {
            handle.attach_stdin(stdin_pipe);
            None
        } else {
            stdin_pipe
        };

        // Drain stderr on a tiny helper thread so pipe buffers can never deadlock.
        let stderr_handle = child.stderr.take().map(|mut stderr| {
            std::thread::Builder::new().name("fx-fea-stderr".into()).spawn(move || {
                let mut buf = String::new();
                let _ = stderr.read_to_string(&mut buf);
                buf
            })
        });

        // Stream NDJSON progress lines from stdout on this runner thread.
        let mut stdout_fallback = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(prog) = serde_json::from_str::<WireProgress>(trimmed) {
                    if let Some(slot) = progress {
                        slot.set(prog);
                    }
                } else if stdout_fallback.len() < 32 {
                    stdout_fallback.push(trimmed.to_owned());
                }
            }
        }

        let status = child.wait().map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("waiting for fea-worker: {e}"))
        })?;
        let stderr_text = stderr_handle.and_then(|res| res.ok()).and_then(|h| h.join().ok()).unwrap_or_default();

        if let Some(handle) = cancel {
            handle.detach_stdin();
            if handle.is_cancelled() {
                let _ = std::fs::remove_dir_all(&job_dir);
                return Err(SolveFailure::cancelled());
            }
        }
        drop(_stdin_keepalive);

        let results_dir = job_dir.join("results");
        if !status.success() {
            // Check structured results/error.json FIRST before cleaning up job_dir.
            let error_path = results_dir.join("error.json");
            if let Ok(err_bytes) = std::fs::read(&error_path)
                && let Ok(wire_err) = serde_json::from_slice::<WireError>(&err_bytes)
            {
                let _ = std::fs::remove_dir_all(&job_dir);
                return Err(SolveFailure::from_wire(super::scope_error_hint(wire_err, &job.analysis)));
            }
            let _ = std::fs::remove_dir_all(&job_dir);
            let detail = if !stderr_text.trim().is_empty() { stderr_text.trim().to_owned() } else { stdout_fallback.join("\n") };
            return Err(SolveFailure::plain(format!("fea-worker exited with {status}: {detail}")));
        }

        let summary_path = results_dir.join("summary.json");
        let summary_bytes = std::fs::read(&summary_path).map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("read worker output `{}`: {e}", summary_path.display()))
        })?;
        let summary: WireResultSummary = serde_json::from_slice(&summary_bytes).map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("parse worker summary JSON: {e}"))
        })?;
        if summary.protocol_version != PROTOCOL_VERSION {
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(SolveFailure::from_wire(WireError {
                protocol_version: PROTOCOL_VERSION,
                code: WireErrorCode::ProtocolMismatch,
                message: format!("worker returned protocol_version {}, expected {PROTOCOL_VERSION}", summary.protocol_version),
                owner: None,
                hint: Some(UPDATE_WORKER_HINT.into()),
                free_motions: Vec::new(),
            }));
        }

        // A surface field the summary names but that is missing or does not decode is a failed
        // run, never a result without contours (nor a damaged cache entry).
        let (sf, sf_bytes) = match summary.surface_field_file.as_deref() {
            Some(rel) => {
                let bytes = std::fs::read(results_dir.join(rel)).map_err(|e| {
                    let _ = std::fs::remove_dir_all(&job_dir);
                    SolveFailure::plain(format!("fea-worker reported success but its result file `{rel}` cannot be read: {e}"))
                })?;
                let field = WireSurfaceField::from_bytes(&bytes).map_err(|e| {
                    let _ = std::fs::remove_dir_all(&job_dir);
                    SolveFailure::plain(format!("fea-worker wrote a damaged result file `{rel}` ({e}); the result was not used"))
                })?;
                (Some(field), Some(bytes))
            }
            None => (None, None),
        };

        // A requested volume mesh moves into the result's cache entry before the job dir goes.
        if let Some(rel) = summary.volume_vtu_file.as_deref() {
            keep_volume_vtu(cache_root, solve_hash, &results_dir, rel);
        }
        // So does the volume result field a filled section cut reads.
        if let Some(rel) = summary.volume_field_file.as_deref() {
            keep_result_file(cache_root, solve_hash, &results_dir, rel, VOLUME_FIELD_NAME);
        }

        let _ = std::fs::remove_dir_all(&job_dir);
        Ok((summary, sf, sf_bytes))
    }

    /// A worker reply in the wrong protocol version.
    fn protocol_mismatch(got: u32) -> SolveFailure {
        SolveFailure::from_wire(WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::ProtocolMismatch,
            message: format!("worker returned protocol_version {got}, expected {PROTOCOL_VERSION}"),
            owner: None,
            hint: Some(UPDATE_WORKER_HINT.into()),
            free_motions: Vec::new(),
        })
    }

    /// Run `fea-worker suggest-ties <dir>` on `request` (written as `<dir>/suggest_request.json`)
    /// and read its `<dir>/suggestions.json` (or a JSON reply on stdout).
    pub fn invoke_suggest_ties(
        worker_bin: &Path,
        cache_root: &Path,
        request: &WireSuggestTiesRequest,
    ) -> Result<WireSuggestTiesResponse, SolveFailure> {
        claim_cache_root(cache_root);
        let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let job_dir = cache_root.join("jobs").join(format!("suggest-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&job_dir).map_err(|e| SolveFailure::plain(format!("create job dir `{}`: {e}", job_dir.display())))?;
        let outcome = suggest_in(worker_bin, &job_dir, request);
        let _ = std::fs::remove_dir_all(&job_dir);
        let response = outcome?;
        if response.protocol_version != PROTOCOL_VERSION {
            return Err(protocol_mismatch(response.protocol_version));
        }
        Ok(response)
    }

    fn suggest_in(worker_bin: &Path, job_dir: &Path, request: &WireSuggestTiesRequest) -> Result<WireSuggestTiesResponse, SolveFailure> {
        let bytes = serde_json::to_vec(request).map_err(|e| SolveFailure::plain(format!("serialize suggest request: {e}")))?;
        let tmp = job_dir.join("suggest_request.json.tmp");
        std::fs::write(&tmp, bytes).map_err(|e| SolveFailure::plain(format!("write suggest_request.json: {e}")))?;
        std::fs::rename(&tmp, job_dir.join("suggest_request.json")).map_err(|e| SolveFailure::plain(format!("commit suggest_request.json: {e}")))?;

        let output = Command::new(worker_bin)
            .arg("suggest-ties")
            .arg(job_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| SolveFailure::plain(format!("failed to spawn fea-worker `{}`: {e}", worker_bin.display())))?;

        if let Ok(bytes) = std::fs::read(job_dir.join("suggestions.json")) {
            return serde_json::from_slice(&bytes).map_err(|e| SolveFailure::plain(format!("parse worker suggestions JSON: {e}")));
        }
        for error_path in [job_dir.join("error.json"), job_dir.join("results").join("error.json")] {
            if let Ok(bytes) = std::fs::read(&error_path)
                && let Ok(wire_err) = serde_json::from_slice::<WireError>(&bytes)
            {
                return Err(SolveFailure::from_wire(wire_err));
            }
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(response) = stdout.lines().rev().find_map(|line| serde_json::from_str::<WireSuggestTiesResponse>(line.trim()).ok()) {
            return Ok(response);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if stderr.trim().is_empty() { stdout.trim().to_owned() } else { stderr.trim().to_owned() };
        Err(SolveFailure::plain(format!("fea-worker suggest-ties exited with {} and wrote no suggestions: {detail}", output.status)))
    }
}

/// Probe `fea-worker version --json` directly for a known binary path (cached per `(path, mtime)`).
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_worker_info(worker_bin: &std::path::Path) -> Result<WireWorkerInfo, String> {
    native::probe_worker_info(worker_bin)
}

/// Probe worker availability, version/protocol handshake, and cache directory.
pub fn probe_runtime(explicit_worker: Option<&str>) -> RuntimeProbe {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let worker_bin = native::find_worker_binary(explicit_worker);
        let worker_path = worker_bin.as_ref().map(|p| p.to_string_lossy().into_owned());
        let worker_info = worker_bin.as_deref().and_then(|p| native::probe_worker_info(p).ok());
        let cache_dir = native::resolve_cache_dir(None).ok().map(|p| p.to_string_lossy().into_owned());
        RuntimeProbe { worker_available: worker_info.is_some(), worker_path, worker_info, cache_dir }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_worker;
        RuntimeProbe { worker_available: false, worker_path: None, worker_info: None, cache_dir: None }
    }
}

/// Best-effort worker cache fingerprint (cached per `(path, mtime)`, zero spawns after first probe).
#[must_use]
pub fn probe_worker_fingerprint(explicit_worker: Option<&str>) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let bin = native::find_worker_binary(explicit_worker)?;
        native::probe_worker_info(&bin).ok().map(|info| info.cache_fingerprint())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_worker;
        None
    }
}

/// Resolve and handshake the worker binary, returning its verified [`WireWorkerInfo`] or a
/// structured [`SolveFailure`] (with [`WireErrorCode::ProtocolMismatch`] when versions disagree).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn require_worker_info(explicit_worker: Option<&str>) -> Result<(std::path::PathBuf, WireWorkerInfo), SolveFailure> {
    let worker_bin = native::find_worker_binary(explicit_worker).ok_or_else(|| {
        SolveFailure::plain(format!("fea-worker binary not found (pass `worker_bin`, set `{WORKER_BIN_ENV}`, or put `fea-worker` on PATH)"))
    })?;
    match native::probe_worker_info(&worker_bin) {
        Ok(info) => Ok((worker_bin, info)),
        Err(msg) => {
            if msg.contains("protocol mismatch") {
                Err(SolveFailure::from_wire(WireError {
                    protocol_version: fx_fea_types::PROTOCOL_VERSION,
                    code: WireErrorCode::ProtocolMismatch,
                    message: msg,
                    owner: None,
                    hint: Some(native::UPDATE_WORKER_HINT.into()),
                    free_motions: Vec::new(),
                }))
            } else {
                Err(SolveFailure::plain(msg))
            }
        }
    }
}

/// The sidecar cache root: `explicit`, else `FX_FEA_CACHE_DIR`, else the platform cache folder.
///
/// # Errors
/// No cache folder in the browser build.
pub fn resolve_cache_root(explicit_cache_dir: Option<&str>) -> Result<std::path::PathBuf, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::resolve_cache_dir(explicit_cache_dir)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_cache_dir;
        Err("the browser build has no FEA cache folder".to_owned())
    }
}

/// The cached volume mesh (`mesh.vtu`) for `solve_hash`, if one was exported.
#[must_use]
pub fn cached_volume_vtu(solve_hash: &str, explicit_cache_dir: Option<&str>) -> Option<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).ok()?;
        native::cached_volume_vtu(&cache_root, solve_hash)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (solve_hash, explicit_cache_dir);
        None
    }
}

/// Load a cached summary and optional [`WireSurfaceField`] for `solve_hash`, if present on disk.
pub fn load_cached_result(solve_hash: &str, explicit_cache_dir: Option<&str>) -> Option<(WireResultSummary, Option<WireSurfaceField>)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).ok()?;
        native::read_cached(&cache_root, solve_hash)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (solve_hash, explicit_cache_dir);
        None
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

/// Load the cached volume result field (`FXVF` v1) for `solve_hash`, if present on disk and valid.
pub fn load_cached_volume_field(solve_hash: &str, explicit_cache_dir: Option<&str>) -> Option<Arc<WireVolumeField>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).ok()?;
        native::read_cached_volume_field(&cache_root, solve_hash).map(Arc::new)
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
    progress: Option<&ProgressSlot>,
) -> Result<(WireResultSummary, Option<WireSurfaceField>, bool), SolveFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).map_err(SolveFailure::plain)?;
        if !bypass_cache && let Some((cached_summary, cached_sf)) = native::read_cached(&cache_root, solve_hash) {
            return Ok((cached_summary, cached_sf, true));
        }
        let (worker_bin, _info) = require_worker_info(explicit_worker)?;
        let (summary, sf, sf_bytes) = native::invoke_worker(&worker_bin, &cache_root, solve_hash, job, cancel, progress)?;
        let _ = native::write_cached(&cache_root, solve_hash, &summary, sf_bytes.as_deref());
        Ok((summary, sf, false))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (job, solve_hash, explicit_worker, explicit_cache_dir, bypass_cache, cancel, progress);
        Err(SolveFailure::plain("sim.solve requires the native fea-worker process and is not available in the browser build yet"))
    }
}

/// Non-blocking background FEA solve job handle for desktop UI threads.
pub struct FeaSolveJob {
    pub study_id: String,
    pub session_uid: u64,
    pub doc_revision: u64,
    cancel: CancelHandle,
    progress: ProgressSlot,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<Result<CompletedSolve, SolveFailure>>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<Result<CompletedSolve, SolveFailure>>,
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
        Self::start_for_revision(doc_json, study, 0, 0, tolerance, worker_bin, cache_dir, bypass_cache)
    }

    /// Spawn a background solve tagged with `(session_uid, doc_revision)` for strict UI identity checks.
    #[allow(clippy::too_many_arguments)]
    pub fn start_for_revision(
        doc_json: String,
        study: fx_fea_types::FeaStudy,
        doc_revision: u64,
        session_uid: u64,
        tolerance: solidcraft_exchange::Tolerance,
        worker_bin: Option<String>,
        cache_dir: Option<String>,
        bypass_cache: bool,
    ) -> Self {
        let study_id = study.id.clone();
        let cancel = CancelHandle::new();
        let progress = ProgressSlot::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_bg = cancel.clone();
            let progress_bg = progress.clone();
            let _ = std::thread::Builder::new().name("fx-fea-solve".into()).spawn(move || {
                let outcome = crate::run_study_pipeline(
                    &doc_json,
                    &study,
                    tolerance,
                    worker_bin.as_deref(),
                    cache_dir.as_deref(),
                    bypass_cache,
                    Some(&cancel_bg),
                    Some(&progress_bg),
                );
                let _ = tx.send(outcome);
            });
            Self { study_id, session_uid, doc_revision, cancel, progress, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, study, tolerance, worker_bin, cache_dir, bypass_cache);
            Self {
                study_id,
                session_uid,
                doc_revision,
                cancel,
                progress,
                immediate: Some(Err(SolveFailure::plain(
                    "sim.solve requires the native fea-worker process and is not available in the browser build yet",
                ))),
            }
        }
    }

    /// Latest coarse stage progress reported by `fea-worker` on stdout.
    #[must_use]
    pub fn progress(&self) -> Option<WireProgress> {
        self.progress.get()
    }

    /// Cancel the running job (closing worker stdin to trigger immediate EOF shutdown).
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<Result<CompletedSolve, SolveFailure>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err(SolveFailure::plain("FEA background worker thread terminated unexpectedly")))
                }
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

/// What a convergence study tracks and where it runs (see [`crate::converge::run_convergence_study`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConvergeRequest {
    /// Track the peak averaged von Mises stress on this CAD face.
    pub face_name: Option<String>,
    /// Track the stress at the exterior node nearest this point (metres).
    pub probe_point_m: Option<[f64; 3]>,
    pub worker_bin: Option<String>,
    pub cache_dir: Option<String>,
}

type ConvergeOutcome = Result<(fx_fea_types::ConvergenceReport, CompletedSolve), SolveFailure>;

/// Non-blocking background 3-level mesh convergence study for desktop UI threads.
pub struct FeaConvergeJob {
    pub study_id: String,
    pub session_uid: u64,
    pub doc_revision: u64,
    cancel: CancelHandle,
    progress: ProgressSlot,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<ConvergeOutcome>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<ConvergeOutcome>,
}

impl FeaConvergeJob {
    /// Spawn a background convergence study tagged with `(session_uid, doc_revision)`.
    pub fn start(
        doc_json: String,
        study: fx_fea_types::FeaStudy,
        doc_revision: u64,
        session_uid: u64,
        tolerance: solidcraft_exchange::Tolerance,
        request: ConvergeRequest,
    ) -> Self {
        let study_id = study.id.clone();
        let cancel = CancelHandle::new();
        let progress = ProgressSlot::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_bg = cancel.clone();
            let progress_bg = progress.clone();
            let _ = std::thread::Builder::new().name("fx-fea-converge".into()).spawn(move || {
                let outcome = crate::converge::run_convergence_study(
                    &doc_json,
                    &study,
                    tolerance,
                    request.worker_bin.as_deref(),
                    request.cache_dir.as_deref(),
                    request.face_name.as_deref(),
                    request.probe_point_m,
                    Some(&cancel_bg),
                    Some(&progress_bg),
                );
                let _ = tx.send(outcome);
            });
            Self { study_id, session_uid, doc_revision, cancel, progress, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, study, tolerance, request);
            Self {
                study_id,
                session_uid,
                doc_revision,
                cancel,
                progress,
                immediate: Some(Err(SolveFailure::plain(
                    "sim.converge requires the native fea-worker process and is not available in the browser build yet",
                ))),
            }
        }
    }

    /// Latest progress, labelled with its mesh level (`Coarse (1/3): …`).
    #[must_use]
    pub fn progress(&self) -> Option<WireProgress> {
        self.progress.get()
    }

    /// Cancel the running study (closing the current worker's stdin).
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking poll for completion.
    pub fn try_poll(&mut self) -> Option<ConvergeOutcome> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(SolveFailure::plain("FEA convergence thread terminated unexpectedly"))),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

impl Drop for FeaConvergeJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Non-blocking background staleness, broken-BC, and cache-hit checker for desktop UI threads.
pub struct FeaCheckJob {
    pub session_uid: u64,
    pub doc_revision: u64,
    pub study_id: String,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<CheckOutcome>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<CheckOutcome>,
}

impl FeaCheckJob {
    /// Spawn a background check on `(session_uid, doc_revision, study)` to verify body/face bindings
    /// and restore cached solves immediately (e.g. on Undo or study switch) without touching the window thread.
    pub fn start(
        doc_json: String,
        study: fx_fea_types::FeaStudy,
        doc_revision: u64,
        session_uid: u64,
        tolerance: solidcraft_exchange::Tolerance,
        worker_bin: Option<String>,
        cache_dir: Option<String>,
    ) -> Self {
        let study_id = study.id.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = std::thread::Builder::new().name("fx-fea-check".into()).spawn(move || {
                let outcome = crate::check_study_status(&doc_json, &study, tolerance, worker_bin.as_deref(), cache_dir.as_deref());
                let _ = tx.send(outcome);
            });
            Self { session_uid, doc_revision, study_id, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, study, tolerance, worker_bin, cache_dir);
            Self { session_uid, doc_revision, study_id, immediate: Some(CheckOutcome::Stale { keys: StalenessKeys::default() }) }
        }
    }

    /// Non-blocking poll for check completion.
    pub fn try_poll(&mut self) -> Option<CheckOutcome> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(CheckOutcome::Error("FEA check thread terminated unexpectedly".into())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

/// Ask the worker for bonded-tie candidates between `request.bodies` (touching or nearly touching
/// faces of different bodies). Never changes a study.
///
/// # Errors
/// No worker, a worker failure, or the browser build (no worker process there).
pub fn suggest_ties(
    request: &WireSuggestTiesRequest,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
) -> Result<Vec<WireTieSuggestion>, SolveFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (bin, _info) = require_worker_info(worker_bin)?;
        let cache_root = native::resolve_cache_dir(cache_dir).map_err(SolveFailure::plain)?;
        native::invoke_suggest_ties(&bin, &cache_root, request).map(|r| r.suggestions)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (request, worker_bin, cache_dir);
        Err(SolveFailure::plain(SUGGEST_TIES_BROWSER))
    }
}

/// Why tie suggestions are unavailable in the browser build.
#[cfg(target_arch = "wasm32")]
const SUGGEST_TIES_BROWSER: &str = "sim.ties.suggest requires the native fea-worker process and is not available in the browser build yet";

/// Non-blocking background bonded-tie suggestion for desktop UI threads.
pub struct FeaSuggestJob {
    pub session_uid: u64,
    pub doc_revision: u64,
    pub study_id: String,
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<Result<Vec<WireTieSuggestion>, SolveFailure>>,
    #[cfg(target_arch = "wasm32")]
    immediate: Option<Result<Vec<WireTieSuggestion>, SolveFailure>>,
}

impl FeaSuggestJob {
    /// Spawn a background tie suggestion for `study` on `(session_uid, doc_revision)`.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        doc_json: String,
        study: fx_fea_types::FeaStudy,
        doc_revision: u64,
        session_uid: u64,
        tolerance: solidcraft_exchange::Tolerance,
        tolerance_m: f64,
        worker_bin: Option<String>,
        cache_dir: Option<String>,
    ) -> Self {
        let study_id = study.id.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = std::thread::Builder::new().name("fx-fea-suggest".into()).spawn(move || {
                let outcome = crate::suggest_study_ties(&doc_json, &study, tolerance, tolerance_m, worker_bin.as_deref(), cache_dir.as_deref());
                let _ = tx.send(outcome);
            });
            Self { session_uid, doc_revision, study_id, rx }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_json, study, tolerance, tolerance_m, worker_bin, cache_dir);
            Self { session_uid, doc_revision, study_id, immediate: Some(Err(SolveFailure::plain(SUGGEST_TIES_BROWSER))) }
        }
    }

    /// Non-blocking poll for the suggestions.
    pub fn try_poll(&mut self) -> Option<Result<Vec<WireTieSuggestion>, SolveFailure>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(res) => Some(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err(SolveFailure::plain("FEA tie suggestion thread terminated unexpectedly")))
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.immediate.take()
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A fresh, empty temporary folder for one test.
    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("fx-fea-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// A solve-hash-shaped entry name: 64 hex digits ending in `i`.
    fn hash_name(i: u32) -> String {
        format!("{i:064x}")
    }

    #[test]
    fn cache_eviction_caps_entries_and_preserves_kept_hash() {
        let root = temp_root("evict-test");
        assert!(native::claim_cache_root(&root));
        let results = root.join("results");
        std::fs::create_dir_all(&results).unwrap();

        for i in 0..5 {
            let dir = results.join(hash_name(i));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("summary.json"), vec![b'x'; 128]).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }

        // Keep max 2 entries, protecting entry 0 even though it is the oldest.
        native::evict_cache_with_limits(&root, &hash_name(0), 2, u64::MAX, Duration::from_secs(3600));
        let mut remaining: Vec<String> =
            std::fs::read_dir(&results).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        remaining.sort();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&hash_name(0)), "kept hash must never be deleted: {remaining:?}");
        assert!(remaining.contains(&hash_name(4)), "newest hash should remain: {remaining:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// R4: `cache_dir` pointed at a folder that is not a cache (someone's project with its own
    /// `results/` and `jobs/`) never loses a file to eviction, even when everything is over the
    /// limits and old.
    #[test]
    fn cache_eviction_never_deletes_a_foreign_folder() {
        let fill = |root: &std::path::Path| {
            for dir in ["results/run-1", "results/notes", "jobs/train-7", "jobs/ab-1-2", &format!("results/{}", hash_name(1))] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
                std::fs::write(root.join(dir).join("data.txt"), b"keep me").unwrap();
            }
            std::fs::write(root.join("jobs/loose-file.txt"), b"keep me").unwrap();
            std::fs::write(root.join("README.md"), b"my project").unwrap();
        };
        let count = |root: &std::path::Path| walk_count(root);

        // Unmarked: the project folder is never claimed, and nothing in it is deleted, not even
        // the entry whose name looks like a solve hash.
        let project = temp_root("foreign-project");
        fill(&project);
        let before = count(&project);
        assert!(!native::claim_cache_root(&project), "a folder with other files must not become a cache");
        assert!(!project.join(native::CACHE_MARKER).exists());
        native::evict_cache_with_limits(&project, "none", 0, 0, Duration::ZERO);
        assert_eq!(count(&project), before);
        assert!(project.join("results").join(hash_name(1)).join("data.txt").is_file());

        // Marked (say a user put the marker there): still only this cache's own names go.
        std::fs::write(project.join(native::CACHE_MARKER), b"").unwrap();
        let ours = project.join("jobs").join(format!("{}-12-3", &hash_name(9)[..16]));
        std::fs::create_dir_all(&ours).unwrap();
        std::fs::create_dir_all(project.join("jobs/suggest-12-4")).unwrap();
        native::evict_cache_with_limits(&project, "none", 0, 0, Duration::ZERO);
        assert!(!ours.exists() && !project.join("jobs/suggest-12-4").exists(), "this cache's own old job folders go");
        assert!(!project.join("results").join(hash_name(1)).exists(), "a solve-hash entry over the limits goes");
        for kept in
            ["results/run-1/data.txt", "results/notes/data.txt", "jobs/train-7/data.txt", "jobs/ab-1-2/data.txt", "jobs/loose-file.txt", "README.md"]
        {
            assert!(project.join(kept).is_file(), "{kept} was deleted");
        }
        let _ = std::fs::remove_dir_all(&project);

        // A new or empty folder, or a cache from before the marker, is claimed.
        let fresh = std::env::temp_dir().join(format!("fx-fea-fresh-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fresh);
        assert!(native::claim_cache_root(&fresh));
        assert!(fresh.join(native::CACHE_MARKER).is_file());
        let legacy = temp_root("legacy-cache");
        std::fs::create_dir_all(legacy.join("results").join(hash_name(2))).unwrap();
        std::fs::create_dir_all(legacy.join("jobs")).unwrap();
        std::fs::create_dir_all(legacy.join("exports")).unwrap();
        assert!(native::claim_cache_root(&legacy));
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&legacy);
    }

    #[test]
    fn cache_entry_names_have_the_shapes_the_cache_makes() {
        assert!(native::is_solve_hash_name(&hash_name(7)));
        assert!(!native::is_solve_hash_name(&hash_name(7).to_uppercase().replace('0', "A")));
        assert!(!native::is_solve_hash_name("hash-0"));
        assert!(!native::is_solve_hash_name(&format!("{}0", hash_name(7))));
        assert!(native::is_job_dir_name("0123456789abcdef-4242-1"));
        assert!(native::is_job_dir_name("suggest-4242-17"));
        for bad in ["0123456789abcdef-4242", "0123456789abcdef-x-1", "train-7", "suggest--1", "0123456789abcde-1-1", "a-b-c-d", ""] {
            assert!(!native::is_job_dir_name(bad), "{bad}");
        }
    }

    /// Files and folders under `root`, recursively.
    fn walk_count(root: &std::path::Path) -> usize {
        std::fs::read_dir(root).map_or(0, |rd| rd.flatten().map(|e| 1 + if e.path().is_dir() { walk_count(&e.path()) } else { 0 }).sum())
    }

    /// A summary for `job_id` in this protocol, naming a surface field.
    fn summary_json(job_id: &str) -> String {
        serde_json::json!({"protocol_version": fx_fea_types::PROTOCOL_VERSION, "job_id": job_id, "study_id": "s", "node_count": 4,
            "element_count": 1, "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 1e-6,
            "cad_volume_error_rel": null, "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0,
            "max_displacement_m": 1e-6, "max_von_mises_pa": 1.0, "min_safety_factor": null, "applied_force_n": [0.0, 0.0, 0.0],
            "reaction_force_n": [0.0, 0.0, 0.0], "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1,
            "solve_elapsed_ms": 1, "warnings": [], "surface_field_file": "surface_field.bin"})
        .to_string()
    }

    /// The bytes of a small valid surface field.
    fn surface_field_bytes() -> Vec<u8> {
        WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            face_names: vec!["F".into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        }
        .to_bytes()
        .unwrap()
    }

    /// R6: a damaged cache entry is a miss (the study solves again), never a result shown
    /// without its contours or from a summary that does not parse.
    #[test]
    fn a_damaged_cache_entry_is_not_trusted() {
        let root = temp_root("damaged-cache");
        let hash = hash_name(3);
        let entry = root.join("results").join(&hash);
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(entry.join("summary.json"), summary_json(&hash)).unwrap();
        std::fs::write(entry.join("surface_field.bin"), surface_field_bytes()).unwrap();
        let (summary, field) = native::read_cached(&root, &hash).expect("an intact entry is a hit");
        assert_eq!(summary.job_id, hash);
        assert!(field.is_some());

        let good = surface_field_bytes();
        std::fs::write(entry.join("surface_field.bin"), &good[..good.len() / 2]).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a truncated surface field is a miss");
        std::fs::remove_file(entry.join("surface_field.bin")).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a missing surface field is a miss");
        std::fs::write(entry.join("surface_field.bin"), &good).unwrap();
        let text = summary_json(&hash);
        std::fs::write(entry.join("summary.json"), &text[..text.len() / 2]).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a truncated summary is a miss");
        std::fs::write(entry.join("summary.json"), summary_json("another-hash")).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a summary of another solve is a miss");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stand-in `fea-worker`: a shell script with `body` run for every command. It answers a
    /// `probe` call (made here) with exit 0 at once.
    #[cfg(unix)]
    fn fake_worker(name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fx-fea-fake-workers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n[ \"$1\" = probe ] && exit 0\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Another test thread that forked while this file was open for writing keeps it busy
        // (ETXTBSY) until its child execs; wait that out so the real call never sees it.
        for _ in 0..200 {
            match std::process::Command::new(&path).arg("probe").status() {
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
        path
    }

    /// The golden job: any valid job does, the fake workers do not read it.
    fn any_job() -> fx_fea_types::WireJob {
        let golden: serde_json::Value = serde_json::from_str(include_str!("../../fx-fea-types/tests/fixtures/protocol_v3_golden.json")).unwrap();
        serde_json::from_value(golden["job"].clone()).unwrap()
    }

    /// Run `worker` on a job in a fresh cache; the error, and whether the job folder was removed.
    #[cfg(unix)]
    fn run_fake(name: &str, worker: &std::path::Path, cancel: Option<&CancelHandle>) -> (SolveFailure, bool) {
        let root = temp_root(name);
        let hash = hash_name(5);
        let err = native::invoke_worker(worker, &root, &hash, &any_job(), cancel, None).expect_err("the run must fail");
        let jobs_left = std::fs::read_dir(root.join("jobs")).map_or(0, |rd| rd.count());
        assert!(native::read_cached(&root, &hash).is_none(), "a failed run must not leave a cache entry");
        let _ = std::fs::remove_dir_all(&root);
        (err, jobs_left == 0)
    }

    /// R6: a worker that is killed (or crashes) mid-job, leaving no error.json, is a clean error
    /// naming how it ended; its job folder is cleaned up.
    #[cfg(unix)]
    #[test]
    fn a_worker_killed_mid_job_is_a_clean_error() {
        let worker = fake_worker("killed", "echo '{\"stage\":\"solving\",\"message\":\"Solving\"}'\nkill -9 $$");
        let (err, cleaned) = run_fake("killed", &worker, None);
        assert!(err.wire_error.is_none());
        assert!(err.message.starts_with("fea-worker exited with"), "{err}");
        assert!(err.message.contains('9') || err.message.contains("KILL"), "{err}");
        assert!(cleaned, "the job folder must be removed");

        let worker = fake_worker("crashed", "echo 'thread main panicked: boom' >&2\nexit 101");
        let (err, cleaned) = run_fake("crashed", &worker, None);
        assert!(err.message.contains("101") && err.message.contains("boom"), "{err}");
        assert!(cleaned);
    }

    /// R6: a worker that reports success but leaves a truncated summary or a damaged surface
    /// field is an error, not a result (and nothing is cached).
    #[cfg(unix)]
    #[test]
    fn a_truncated_worker_result_is_reported_not_trusted() {
        let worker =
            fake_worker("truncated-summary", "mkdir -p \"$2/results\"\nprintf '{\"protocol_version\":3,\"job_' > \"$2/results/summary.json\"");
        let (err, cleaned) = run_fake("truncated-summary", &worker, None);
        assert!(err.message.contains("parse worker summary JSON"), "{err}");
        assert!(cleaned);

        let src = temp_root("damaged-field-src");
        std::fs::write(src.join("summary.json"), summary_json(&hash_name(5))).unwrap();
        let good = surface_field_bytes();
        std::fs::write(src.join("surface_field.bin"), &good[..good.len() - 7]).unwrap();
        let body = format!("mkdir -p \"$2/results\"\ncp '{0}/summary.json' '{0}/surface_field.bin' \"$2/results/\"", src.display());
        let worker = fake_worker("damaged-field", &body);
        let (err, cleaned) = run_fake("damaged-field", &worker, None);
        assert!(err.message.contains("damaged result file `surface_field.bin`"), "{err}");
        assert!(cleaned);
        let _ = std::fs::remove_dir_all(&src);
    }

    /// R6: cancelling a running job closes the worker's stdin; the run ends as cancelled at once.
    #[cfg(unix)]
    #[test]
    fn cancelling_a_running_job_ends_it_as_cancelled() {
        // Says it is solving, then waits for stdin to close as the real worker's watchdog does.
        let worker = fake_worker("cancel", "echo '{\"stage\":\"solving\",\"message\":\"Solving\"}'\ncat > /dev/null\nexit 130");
        let cancel = CancelHandle::new();
        let canceller = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                cancel.cancel();
            })
        };
        let start = std::time::Instant::now();
        let (err, cleaned) = run_fake("cancel", &worker, Some(&cancel));
        canceller.join().unwrap();
        assert!(err.is_cancelled(), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10), "cancel took {:?}", start.elapsed());
        assert!(cleaned);
    }

    /// R3: a worker in another protocol version is refused at the handshake with advice to
    /// update it, before any job is sent.
    #[cfg(unix)]
    #[test]
    fn a_worker_in_another_protocol_is_refused_with_update_advice() {
        let reply = r#"{"protocol_version":2,"worker_version":"0.1.0","worker_git_rev":"old","fieldcraft_rev":"cd61ee70"}"#;
        let worker = fake_worker("old-protocol", &format!("echo '{reply}'"));
        let err = require_worker_info(Some(&worker.to_string_lossy())).expect_err("a protocol-2 worker must be refused");
        let wire = err.wire_error.as_deref().expect("structured error");
        assert_eq!(wire.code, WireErrorCode::ProtocolMismatch);
        assert!(wire.message.contains("protocol_version 2") && wire.message.contains(&format!("expected {}", fx_fea_types::PROTOCOL_VERSION)));
        assert!(err.to_string().contains("Update fea-worker"), "{err}");
    }

    #[test]
    fn progress_levels_label_messages_and_map_fractions_into_the_whole_run() {
        let slot = ProgressSlot::new();
        slot.set_level(Some(("Medium (2/3)", 1, 3)));
        slot.set(WireProgress { stage: fx_fea_types::WireStage::Solving, message: "Factorizing".into(), fraction: Some(0.5) });
        let p = slot.get().unwrap();
        assert_eq!(p.message, "Medium (2/3): Factorizing");
        assert!((p.fraction.unwrap() - 0.5).abs() < 1e-6, "{p:?}");
        slot.set(WireProgress { stage: fx_fea_types::WireStage::Meshing, message: String::new(), fraction: None });
        let p = slot.get().unwrap();
        assert_eq!(p.message, "Medium (2/3)");
        assert!((p.fraction.unwrap() - 1.0 / 3.0).abs() < 1e-6);
        slot.set_level(None);
        slot.set(WireProgress { stage: fx_fea_types::WireStage::Solving, message: "plain".into(), fraction: Some(f32::NAN) });
        assert_eq!(slot.get().unwrap().message, "plain");
    }

    #[test]
    fn solve_failure_formats_structured_wire_error() {
        let err = WireError {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            code: WireErrorCode::UnderConstrained,
            message: "Model is under-constrained".into(),
            owner: Some("Clamp".into()),
            hint: Some("Fix all 6 rigid-body modes".into()),
            free_motions: vec!["Tx".into(), "Rz".into()],
        };
        let fail = SolveFailure::from_wire(err);
        let text = fail.to_string();
        assert!(text.contains("Model is under-constrained"));
        assert!(text.contains("Tx, Rz"));
        assert!(text.contains("Fix all 6 rigid-body modes"));
        assert!(!fail.is_cancelled());
    }

    #[test]
    fn nonlinear_not_converged_advice_stays_on_nonlinear_studies_only() {
        let nonlinear_hint = "Try smaller initial_increment, enable line_search, or check contact/support constraints";
        let err = |hint: &str| WireError {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            code: WireErrorCode::Internal,
            message: "the solve did not converge".into(),
            owner: None,
            hint: Some(hint.into()),
            free_motions: Vec::new(),
        };
        // Nonlinear static: the advice fits and stays.
        let nl = scope_error_hint(err(nonlinear_hint), &WireAnalysisType::nonlinear_default());
        assert_eq!(nl.hint.as_deref(), Some(nonlinear_hint));
        // CFD: its own hint instead, never the structural settings.
        let cfd = SolveFailure::from_wire(scope_error_hint(err(nonlinear_hint), &WireAnalysisType::cfd_default()));
        let text = cfd.to_string();
        assert!(!text.contains("initial_increment") && !text.contains("line_search"), "{text}");
        assert!(text.contains(CFD_NOT_CONVERGED_HINT), "{text}");
        // The worker's own CFD advice is kept as it is.
        let own = scope_error_hint(err("Reduce the inlet speed"), &WireAnalysisType::cfd_default());
        assert_eq!(own.hint.as_deref(), Some("Reduce the inlet speed"));
        // Another analysis just loses the nonlinear advice.
        for analysis in [WireAnalysisType::Static, WireAnalysisType::topology_default(), WireAnalysisType::drop_test_default()] {
            assert!(scope_error_hint(err(nonlinear_hint), &analysis).hint.is_none(), "{analysis:?}");
        }
    }
}
