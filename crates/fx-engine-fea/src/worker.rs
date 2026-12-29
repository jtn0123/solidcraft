//! Out-of-process `fea-worker` runner, content-addressed sidecar cache, non-blocking async
//! solve job handle (`FeaSolveJob`), off-thread staleness / BC check job (`FeaCheckJob`), and
//! off-thread bonded-tie suggestion job (`FeaSuggestJob`).
//!
//! On `wasm32`, process execution and background threads are cleanly stubbed out so the crate
//! compiles for the browser build.

use std::fmt;
use std::sync::Arc;

use fx_fea_types::{
    CAP_CFD_BODY_PORTS, CAP_DROP_VELOCITY_MODE, CAP_FATIGUE_CONSTANT_LOADS, CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_MEASURED_CURVE,
    CAP_FATIGUE_NOTCH_SUPPORT, CAP_FATIGUE_PER_BODY, CAP_FATIGUE_SCATTER, CAP_FATIGUE_SIGNED_STRESS, CAP_FATIGUE_STRENGTH_CYCLES,
    CAP_SHELL_OFFSET_END_LOAD, CAP_THERMAL_BOUNDARY_HEAT, CAP_VOLUME_ALIGNED_FIELDS, PROTOCOL_VERSION, StalenessKeys, WireAnalysisType, WireBody,
    WireDropVelocityMode, WireError, WireErrorCode, WireJob, WireMeanStressCorrection, WireProgress, WireResultSummary, WireSuggestTiesRequest,
    WireSurfaceField, WireTieSuggestion, WireVolumeField, WireWorkerInfo,
};

/// What to do about a worker in another protocol version or missing a required solver capability.
pub(crate) const UPDATE_WORKER_HINT: &str =
    "Update fea-worker to the release that matches this SolidCraft FEA (or rebuild it from source), so both speak the same wire protocol";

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
            // The worker's own message names them already.
            if !we.free_motions.iter().all(|motion| we.message.contains(motion.as_str())) {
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
    /// Solver capabilities advertised by the probed worker (empty when unavailable or pre-v4).
    pub capabilities: Vec<String>,
    /// Capabilities from [`fx_fea_types::WORKER_CAPABILITIES`] missing from the probed worker
    /// (empty when unavailable or when all expected capabilities are advertised).
    pub missing_capabilities: Vec<String>,
    /// Handshake or protocol error when a worker binary exists at `worker_path` but failed
    /// verification (for example a protocol-version mismatch).
    pub worker_error: Option<String>,
}

impl RuntimeProbe {
    /// Why this worker cannot run studies, in the words a solve refusal uses, or `None` when it is
    /// compatible. A worker that fails its handshake (for example protocol 3 against protocol 4)
    /// is unavailable. A worker that lacks solver capabilities stays available, since only a study
    /// that needs a missing capability is refused; the reason still says which are missing.
    #[must_use]
    pub fn unavailable_reason(&self) -> Option<String> {
        if let Some(error) = &self.worker_error {
            return Some(error.clone());
        }
        let info = self.worker_info.as_ref()?;
        if self.missing_capabilities.is_empty() {
            return None;
        }
        let noun = if self.missing_capabilities.len() == 1 { "capability" } else { "capabilities" };
        Some(format!(
            "fea-worker ({} rev {}) is missing required solver {noun}: {}; a study that needs one is refused before it runs",
            info.worker_version,
            info.worker_git_rev,
            self.missing_capabilities.join(", ")
        ))
    }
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

/// Lifecycle phase of a cancellable background operation, synchronizing cancellation with
/// final output publication so a job never reports `cancelled: true` after file replacement starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelPhase {
    /// Normal work in progress; cancellation is permitted and prevents publication.
    Running,
    /// Cancellation has been requested; final publication will be refused.
    Cancelling,
    /// Final publication/commit has started; cancellation is now too late.
    Committing,
}

/// Proof that a cancellable operation entered its final atomic publication/commit critical
/// section before any cancellation arrived.
#[derive(Debug)]
pub struct CommitGuard {
    _private: (),
}

#[cfg(not(target_arch = "wasm32"))]
struct CancelState {
    phase: CancelPhase,
    child_stdin: Option<std::process::ChildStdin>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for CancelState {
    fn default() -> Self {
        Self { phase: CancelPhase::Running, child_stdin: None }
    }
}

/// Non-blocking cancellation handle and commit gate shared with the worker runner and exporters.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub struct CancelHandle {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    state: std::sync::Arc<std::sync::Mutex<CancelState>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl CancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Current synchronized lifecycle phase of the operation.
    #[must_use]
    pub fn phase(&self) -> CancelPhase {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.phase
    }

    /// Atomically transition `Running -> Cancelling` and close the worker's stdin pipe so its EOF
    /// watchdog exits.
    ///
    /// Returns `true` if this call stopped a running operation before commit began, or `false` if
    /// it was already cancelling or had already entered [`CancelPhase::Committing`].
    #[must_use]
    pub fn try_cancel(&self) -> bool {
        let stdin_to_drop = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.phase != CancelPhase::Running {
                return false;
            }
            guard.phase = CancelPhase::Cancelling;
            self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
            guard.child_stdin.take()
        };
        drop(stdin_to_drop);
        true
    }

    /// Request cancellation and immediately close the worker's stdin pipe so its EOF watchdog exits.
    pub fn cancel(&self) {
        let _ = self.try_cancel();
    }

    /// Atomically enter the final publication/commit critical section (`Running -> Committing`).
    ///
    /// Returns `Some(CommitGuard)` if publication may proceed (any subsequent [`Self::try_cancel`]
    /// returns `false`), or `None` if cancellation was already requested (caller must abort
    /// without publishing and clean up staged temporary files).
    #[must_use]
    pub fn try_begin_commit(&self) -> Option<CommitGuard> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match guard.phase {
            CancelPhase::Running => {
                guard.phase = CancelPhase::Committing;
                Some(CommitGuard { _private: () })
            }
            CancelPhase::Committing => Some(CommitGuard { _private: () }),
            CancelPhase::Cancelling => None,
        }
    }

    fn attach_stdin(&self, stdin: Option<std::process::ChildStdin>) {
        let to_drop = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.phase == CancelPhase::Cancelling { stdin } else { std::mem::replace(&mut guard.child_stdin, stdin) }
        };
        drop(to_drop);
    }

    fn detach_stdin(&self) {
        let to_drop = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.child_stdin.take()
        };
        drop(to_drop);
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct CancelHandle {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    phase: std::sync::Arc<std::sync::Mutex<CancelPhase>>,
}

#[cfg(target_arch = "wasm32")]
impl Default for CancelHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_arch = "wasm32")]
impl CancelHandle {
    pub fn new() -> Self {
        Self {
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            phase: std::sync::Arc::new(std::sync::Mutex::new(CancelPhase::Running)),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[must_use]
    pub fn phase(&self) -> CancelPhase {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[must_use]
    pub fn try_cancel(&self) -> bool {
        let mut guard = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != CancelPhase::Running {
            return false;
        }
        *guard = CancelPhase::Cancelling;
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        true
    }

    pub fn cancel(&self) {
        let _ = self.try_cancel();
    }

    #[must_use]
    pub fn try_begin_commit(&self) -> Option<CommitGuard> {
        let mut guard = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            CancelPhase::Running => {
                *guard = CancelPhase::Committing;
                Some(CommitGuard { _private: () })
            }
            CancelPhase::Committing => Some(CommitGuard { _private: () }),
            CancelPhase::Cancelling => None,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
    use std::time::{Duration, SystemTime};

    use fx_fea_types::{
        PROTOCOL_VERSION, WireError, WireErrorCode, WireJob, WireProgress, WireResultSummary, WireSuggestTiesRequest, WireSuggestTiesResponse,
        WireSurfaceField, WireVolumeField, WireWorkerInfo,
    };
    use sha2::{Digest, Sha256};

    use super::{
        CACHE_DIR_ENV, CancelHandle, MAX_CACHE_BYTES, MAX_CACHE_ENTRIES, ORPHAN_JOB_AGE_SECS, ProgressSlot, SolveFailure, UPDATE_WORKER_HINT,
        WORKER_BIN_ENV,
    };

    static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

    type WorkerInfoCache = HashMap<(PathBuf, String), WireWorkerInfo>;
    static WORKER_INFO_CACHE: OnceLock<Mutex<WorkerInfoCache>> = OnceLock::new();

    /// Lock file serializing multi-file cache entry commits and reads across processes.
    const CACHE_LOCK_NAME: &str = ".cache.lock";
    static IN_PROCESS_CACHE_LOCK: OnceLock<RwLock<()>> = OnceLock::new();

    struct CacheReadGuard<'a> {
        // Drop OS file lock before releasing the in-process lock (LIFO with acquisition order).
        _file: Option<std::fs::File>,
        _mem: RwLockReadGuard<'a, ()>,
    }

    struct CacheWriteGuard<'a> {
        // Drop OS file lock before releasing the in-process lock (LIFO with acquisition order).
        _file: Option<std::fs::File>,
        _mem: RwLockWriteGuard<'a, ()>,
    }

    fn lock_cache_read(cache_root: &Path) -> CacheReadGuard<'static> {
        let mem = IN_PROCESS_CACHE_LOCK.get_or_init(|| RwLock::new(())).read().unwrap_or_else(|e| e.into_inner());
        let lock_path = cache_root.join("results").join(CACHE_LOCK_NAME);
        let file = std::fs::File::open(&lock_path).ok().and_then(|f| {
            loop {
                match f.lock_shared() {
                    Ok(()) => break Some(f),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break None,
                }
            }
        });
        CacheReadGuard { _file: file, _mem: mem }
    }

    fn lock_cache_write(cache_root: &Path) -> Result<CacheWriteGuard<'static>, String> {
        let mem = IN_PROCESS_CACHE_LOCK.get_or_init(|| RwLock::new(())).write().unwrap_or_else(|e| e.into_inner());
        let results_dir = cache_root.join("results");
        std::fs::create_dir_all(&results_dir).map_err(|e| format!("create cache dir `{}`: {e}", results_dir.display()))?;
        let lock_path = results_dir.join(CACHE_LOCK_NAME);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("open cache lock `{}`: {e}", lock_path.display()))?;
        let locked = loop {
            match file.lock() {
                Ok(()) => break Some(file),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Unsupported => break None,
                Err(e) => return Err(format!("lock cache `{}`: {e}", lock_path.display())),
            }
        };
        Ok(CacheWriteGuard { _file: locked, _mem: mem })
    }

    fn encode_hex_lower(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
        out
    }

    pub(super) fn sha256_bytes_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        encode_hex_lower(&digest)
    }

    fn sha256_file_hex(path: &Path) -> Result<String, String> {
        let mut file = std::fs::File::open(path).map_err(|e| format!("open `{}` to hash worker binary: {e}", path.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("read `{}` to hash worker binary: {e}", path.display())),
            }
        }
        Ok(encode_hex_lower(&hasher.finalize()))
    }

    /// Cache fingerprint combining wire version metadata with the actual worker executable SHA-256.
    pub(super) fn format_worker_cache_fingerprint(info: &WireWorkerInfo, binary_sha256: &str) -> String {
        format!("{}:bin:{binary_sha256}", info.cache_fingerprint())
    }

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

    /// Hash `worker_bin`, query `<worker_bin> version --json`, validate
    /// `protocol_version == PROTOCOL_VERSION`, and cache the verified [`WireWorkerInfo`] per
    /// `(path, binary_sha256)` so repeated calls for an unchanged executable cost zero spawns while
    /// local rebuilds at the same revision or path immediately get a distinct identity.
    pub fn probe_worker_identity(worker_bin: &Path) -> Result<(WireWorkerInfo, String), String> {
        let binary_sha256 = sha256_file_hex(worker_bin)?;
        let key = (worker_bin.to_path_buf(), binary_sha256.clone());
        let cache = WORKER_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(&key) {
                return Ok((cached.clone(), binary_sha256));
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

        let after_sha256 = sha256_file_hex(worker_bin)?;
        if after_sha256 != binary_sha256 {
            return Err(format!("fea-worker `{}` changed on disk while probing version; retry once the build finishes", worker_bin.display()));
        }

        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, info.clone());
        Ok((info, binary_sha256))
    }

    /// Query `<worker_bin> version --json`, validate `protocol_version == PROTOCOL_VERSION`, and
    /// cache the verified [`WireWorkerInfo`] per `(path, binary_sha256)`.
    pub fn probe_worker_info(worker_bin: &Path) -> Result<WireWorkerInfo, String> {
        probe_worker_identity(worker_bin).map(|(info, _)| info)
    }

    fn is_single_path_component(name: &str) -> bool {
        let mut components = Path::new(name).components();
        matches!((components.next(), components.next()), (Some(std::path::Component::Normal(_)), None))
    }

    fn is_plain_rel_path(rel: &str) -> bool {
        let trimmed = rel.trim();
        if trimmed.is_empty() || trimmed != rel {
            return false;
        }
        let mut components = Path::new(rel).components();
        let Some(first) = components.next() else {
            return false;
        };
        matches!(first, std::path::Component::Normal(_)) && components.all(|c| matches!(c, std::path::Component::Normal(_)))
    }

    fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() {
            return true;
        }
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// Verify that `bytes` is a non-empty, complete VTK XML `UnstructuredGrid` `.vtu` payload.
    pub(super) fn validate_volume_vtu_bytes(bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Err("volume VTU file is empty (0 bytes)".into());
        }
        let start = bytes.iter().position(|b| !b.is_ascii_whitespace());
        let end = bytes.iter().rposition(|b| !b.is_ascii_whitespace());
        let (Some(start), Some(end)) = (start, end) else {
            return Err("volume VTU file contains only whitespace".into());
        };
        let Some(trimmed) = bytes.get(start..=end) else {
            return Err("volume VTU file bounds are invalid".into());
        };
        if !contains_subslice(trimmed, b"<VTKFile") || !contains_subslice(trimmed, b"UnstructuredGrid") {
            return Err("volume VTU file is missing a VTK UnstructuredGrid header".into());
        }
        if !trimmed.ends_with(b"</VTKFile>") {
            return Err("volume VTU file is truncated (missing closing `</VTKFile>` tag)".into());
        }
        Ok(())
    }

    fn write_file_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create cache dir `{}`: {e}", dir.display()))?;
        let pid = std::process::id();
        let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{name}.tmp.{pid}.{seq}"));
        let dst = dir.join(name);
        if let Err(e) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("write cache temp file `{}`: {e}", tmp.display()));
        }
        if let Err(e) = std::fs::rename(&tmp, &dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("commit cache file `{}`: {e}", dst.display()));
        }
        Ok(())
    }

    /// Read a cached summary (and optional surface field) for `solve_hash`. A damaged or legacy
    /// unchecked entry (missing/invalid commit record, altered `summary.json`, inventory mismatch,
    /// or any missing/damaged/substituted required field file) is a miss, so the study solves again
    /// rather than trusting corrupted numbers or incomplete fields.
    pub fn read_cached(cache_root: &Path, solve_hash: &str) -> Option<(WireResultSummary, Option<WireSurfaceField>)> {
        if !is_single_path_component(solve_hash) {
            return None;
        }
        let _lock = lock_cache_read(cache_root);
        let dir = cache_root.join("results").join(solve_hash);
        let (commit, summary) = read_verified_commit_and_summary(&dir, solve_hash).ok()?;
        if let Some(vf_rec) = commit.volume_field.as_ref() {
            // A committed volume field must be intact and match its recorded digest, or the hit
            // would leave cut views and STL export without it, solve after solve.
            WireVolumeField::from_bytes(&read_bound_file(&dir, VOLUME_FIELD_NAME, Some(vf_rec))?).ok()?;
        }
        if let Some(vtu_rec) = commit.volume_vtu.as_ref() {
            // A committed volume mesh must also be intact before trusting the entry.
            read_bound_volume_vtu(&dir, solve_hash, vtu_rec).ok()?;
        }
        let surface_field = match commit.surface_field.as_ref() {
            Some(sf_rec) => Some(WireSurfaceField::from_bytes(&read_bound_file(&dir, SURFACE_FIELD_NAME, Some(sf_rec))?).ok()?),
            None => None,
        };
        Some((summary, surface_field))
    }

    /// Read only the cached surface field for `solve_hash`, if the entry's commit record and
    /// summary verify cleanly and the surface field matches its committed length and SHA-256.
    pub fn read_cached_surface_field(cache_root: &Path, solve_hash: &str) -> Option<WireSurfaceField> {
        if !is_single_path_component(solve_hash) {
            return None;
        }
        let _lock = lock_cache_read(cache_root);
        let dir = cache_root.join("results").join(solve_hash);
        let (commit, _summary) = read_verified_commit_and_summary(&dir, solve_hash).ok()?;
        let bytes = read_bound_file(&dir, SURFACE_FIELD_NAME, commit.surface_field.as_ref())?;
        WireSurfaceField::from_bytes(&bytes).ok()
    }

    /// File name of the serialized solve summary kept in a result's cache entry.
    pub const SUMMARY_NAME: &str = "summary.json";

    /// File name of the surface result field kept in a result's cache entry.
    pub const SURFACE_FIELD_NAME: &str = "surface_field.bin";

    /// File name of the separate final commit record binding `summary.json` and the entry's
    /// required files to a committed solve entry. Written last so a partial write or legacy
    /// unchecked entry never looks committed.
    pub const COMMIT_META_NAME: &str = "commit.meta.json";

    /// Legacy field record name written before [`COMMIT_META_NAME`] covered `summary.json`.
    pub const LEGACY_FIELDS_META_NAME: &str = "fields.meta.json";

    /// Recorded byte length and SHA-256 digest of one cached file.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub(super) struct CachedFileRecord {
        pub(super) byte_len: u64,
        pub(super) sha256: String,
    }

    impl CachedFileRecord {
        pub(super) fn of(bytes: &[u8]) -> Self {
            Self { byte_len: bytes.len() as u64, sha256: sha256_bytes_hex(bytes) }
        }

        pub(super) fn is_valid(&self) -> bool {
            self.byte_len > 0 && is_solve_hash_name(&self.sha256)
        }
    }

    /// Recorded source filename, byte length, and SHA-256 digest of a cached volume `.vtu` file.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub(super) struct CommittedVolumeVtu {
        pub(super) source_file: String,
        pub(super) byte_len: u64,
        pub(super) sha256: String,
    }

    impl CommittedVolumeVtu {
        pub(super) fn is_valid(&self) -> bool {
            is_plain_rel_path(&self.source_file) && self.byte_len > 0 && is_solve_hash_name(&self.sha256)
        }
    }

    /// Separate final commit record for a cache entry ([`COMMIT_META_NAME`]), written last after
    /// all payload files and `summary.json`. Readers verify `summary.json`'s byte length, SHA-256,
    /// and required file inventory against this record before trusting any summary values or
    /// filenames.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub(super) struct EntryCommitMeta {
        pub(super) protocol_version: u32,
        pub(super) job_id: String,
        pub(super) summary: CachedFileRecord,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) surface_field: Option<CachedFileRecord>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) volume_field: Option<CachedFileRecord>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) volume_vtu: Option<CommittedVolumeVtu>,
    }

    /// Verify [`COMMIT_META_NAME`] and [`SUMMARY_NAME`] (byte length, SHA-256 digest, protocol,
    /// job binding, and required file inventory) before trusting any values or filenames from the
    /// cached summary.
    fn read_verified_commit_and_summary(dir: &Path, solve_hash: &str) -> Result<(EntryCommitMeta, WireResultSummary), String> {
        let commit_path = dir.join(COMMIT_META_NAME);
        let commit_bytes = std::fs::read(&commit_path).map_err(|e| format!("cached entry commit record `{COMMIT_META_NAME}` cannot be read: {e}"))?;
        let commit: EntryCommitMeta =
            serde_json::from_slice(&commit_bytes).map_err(|e| format!("parse cached entry commit record `{COMMIT_META_NAME}`: {e}"))?;
        if commit.protocol_version != PROTOCOL_VERSION {
            return Err(format!(
                "cached entry commit record protocol_version {} does not match expected {PROTOCOL_VERSION}",
                commit.protocol_version
            ));
        }
        if commit.job_id != solve_hash {
            return Err(format!("cached entry commit record belongs to job `{}`, expected `{solve_hash}`", commit.job_id));
        }
        if !commit.summary.is_valid() {
            return Err(format!("cached entry commit record `{COMMIT_META_NAME}` has an invalid summary record"));
        }
        if let Some(rec) = &commit.surface_field
            && !rec.is_valid()
        {
            return Err(format!("cached entry commit record `{COMMIT_META_NAME}` has an invalid surface field record"));
        }
        if let Some(rec) = &commit.volume_field
            && !rec.is_valid()
        {
            return Err(format!("cached entry commit record `{COMMIT_META_NAME}` has an invalid volume field record"));
        }
        if let Some(vtu) = &commit.volume_vtu
            && !vtu.is_valid()
        {
            return Err(format!("cached entry commit record `{COMMIT_META_NAME}` has an invalid volume mesh record"));
        }

        let summary_path = dir.join(SUMMARY_NAME);
        let summary_meta = std::fs::metadata(&summary_path).map_err(|e| format!("cached summary `{SUMMARY_NAME}` cannot be read: {e}"))?;
        if summary_meta.len() == 0 {
            return Err(format!("cached summary `{SUMMARY_NAME}` is empty (expected {} bytes)", commit.summary.byte_len));
        }
        if summary_meta.len() != commit.summary.byte_len {
            return Err(format!(
                "cached summary `{SUMMARY_NAME}` length mismatch (got {} bytes, expected {})",
                summary_meta.len(),
                commit.summary.byte_len
            ));
        }
        let summary_bytes = std::fs::read(&summary_path).map_err(|e| format!("read cached summary `{}`: {e}", summary_path.display()))?;
        if summary_bytes.len() as u64 != commit.summary.byte_len {
            return Err(format!(
                "cached summary `{SUMMARY_NAME}` length mismatch (got {} bytes, expected {})",
                summary_bytes.len(),
                commit.summary.byte_len
            ));
        }
        let actual_summary_sha = sha256_bytes_hex(&summary_bytes);
        if actual_summary_sha != commit.summary.sha256 {
            return Err(format!(
                "cached summary `{SUMMARY_NAME}` SHA-256 mismatch (got `{actual_summary_sha}`, expected `{}`)",
                commit.summary.sha256
            ));
        }

        let summary: WireResultSummary =
            serde_json::from_slice(&summary_bytes).map_err(|e| format!("parse cached summary `{}`: {e}", summary_path.display()))?;
        if summary.protocol_version != PROTOCOL_VERSION {
            return Err(format!("cached summary protocol_version {} does not match expected {PROTOCOL_VERSION}", summary.protocol_version));
        }
        if summary.job_id != solve_hash {
            return Err(format!("cached summary job_id `{}` does not match `{solve_hash}`", summary.job_id));
        }

        match (&commit.surface_field, summary.surface_field_file.as_deref()) {
            (Some(_), Some(rel)) if rel == SURFACE_FIELD_NAME => {}
            (None, None) => {}
            _ => return Err(format!("cached summary `surface_field_file` disagrees with commit record for `{solve_hash}`")),
        }
        match (&commit.volume_field, summary.volume_field_file.as_deref()) {
            (Some(_), Some(rel)) if rel == VOLUME_FIELD_NAME => {}
            (None, None) => {}
            _ => return Err(format!("cached summary `volume_field_file` disagrees with commit record for `{solve_hash}`")),
        }
        match (&commit.volume_vtu, summary.volume_vtu_file.as_deref()) {
            (Some(vtu), Some(rel)) if rel == vtu.source_file => {}
            (None, None) => {}
            _ => return Err(format!("cached summary `volume_vtu_file` disagrees with commit record for `{solve_hash}`")),
        }

        Ok((commit, summary))
    }

    /// The bytes of `dir/rel`, only when they match `record` in length and SHA-256 (the length
    /// is checked before the file is read).
    fn read_bound_file(dir: &Path, rel: &str, record: Option<&CachedFileRecord>) -> Option<Vec<u8>> {
        let record = record.filter(|r| r.is_valid())?;
        let path = dir.join(rel);
        if std::fs::metadata(&path).ok()?.len() != record.byte_len {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        (bytes.len() as u64 == record.byte_len && sha256_bytes_hex(&bytes) == record.sha256).then_some(bytes)
    }

    /// Read and verify `dir/mesh.vtu` against its committed length, SHA-256, and VTK envelope.
    fn read_bound_volume_vtu(dir: &Path, solve_hash: &str, record: &CommittedVolumeVtu) -> Result<Vec<u8>, String> {
        let vtu_path = dir.join(VOLUME_VTU_NAME);
        let meta = match std::fs::metadata(&vtu_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` is missing for job `{solve_hash}`"));
            }
            Err(e) => return Err(format!("read cached volume mesh `{}`: {e}", vtu_path.display())),
        };
        if meta.len() == 0 {
            return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` is empty (expected {} bytes)", record.byte_len));
        }
        if meta.len() != record.byte_len {
            return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` length mismatch (got {} bytes, expected {})", meta.len(), record.byte_len));
        }
        let bytes = std::fs::read(&vtu_path).map_err(|e| format!("read cached volume mesh `{}`: {e}", vtu_path.display()))?;
        if bytes.is_empty() {
            return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` is empty (expected {} bytes)", record.byte_len));
        }
        if bytes.len() as u64 != record.byte_len {
            return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` length mismatch (got {} bytes, expected {})", bytes.len(), record.byte_len));
        }
        let actual_sha256 = sha256_bytes_hex(&bytes);
        if actual_sha256 != record.sha256 {
            return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` SHA-256 mismatch (got `{actual_sha256}`, expected `{}`)", record.sha256));
        }
        validate_volume_vtu_bytes(&bytes).map_err(|reason| format!("cached volume mesh `{VOLUME_VTU_NAME}` is invalid: {reason}"))?;
        Ok(bytes)
    }

    /// File name of the volume mesh kept in a result's cache entry.
    pub const VOLUME_VTU_NAME: &str = "mesh.vtu";

    /// Legacy integrity record name paired with [`VOLUME_VTU_NAME`] before [`COMMIT_META_NAME`].
    pub const LEGACY_VOLUME_VTU_META_NAME: &str = "mesh.vtu.meta.json";

    /// File name of the volume result field (`FXVF` v1) kept in a result's cache entry.
    pub const VOLUME_FIELD_NAME: &str = "volume_field.bin";

    /// Validated volume `.vtu` bytes and integrity metadata staged from a worker run.
    #[derive(Debug)]
    pub(super) struct VolumeVtuPayload {
        pub(super) bytes: Vec<u8>,
        pub(super) meta: CommittedVolumeVtu,
    }

    /// Validated outputs collected from a completed `fea-worker` invocation before cache publication.
    #[derive(Debug)]
    pub(super) struct WorkerRunOutput {
        pub(super) summary: WireResultSummary,
        pub(super) surface_field: Option<WireSurfaceField>,
        pub(super) surface_field_bytes: Option<Vec<u8>>,
        pub(super) volume_vtu: Option<VolumeVtuPayload>,
        pub(super) volume_field_bytes: Option<Vec<u8>>,
    }

    /// Read the cached volume result field for `solve_hash`, if the entry's commit record and
    /// summary verify cleanly and the volume field matches its committed length and SHA-256 (an
    /// older unchecked entry, or a damaged or replaced file, is `None`).
    pub fn read_cached_volume_field(cache_root: &Path, solve_hash: &str) -> Option<WireVolumeField> {
        if !is_single_path_component(solve_hash) {
            return None;
        }
        let _lock = lock_cache_read(cache_root);
        let dir = cache_root.join("results").join(solve_hash);
        let (commit, _summary) = read_verified_commit_and_summary(&dir, solve_hash).ok()?;
        let bytes = read_bound_file(&dir, VOLUME_FIELD_NAME, commit.volume_field.as_ref())?;
        WireVolumeField::from_bytes(&bytes).ok()
    }

    /// Validate the worker's volume mesh `results_dir/rel` in a single read and build its
    /// integrity metadata without mutating the cache directory yet.
    fn read_and_validate_volume_vtu(solve_hash: &str, results_dir: &Path, rel: &str) -> Result<VolumeVtuPayload, SolveFailure> {
        if !is_single_path_component(solve_hash) {
            return Err(SolveFailure::plain(format!("invalid solve hash `{solve_hash}` for volume mesh cache")));
        }
        if !is_plain_rel_path(rel) {
            return Err(SolveFailure::plain(format!("fea-worker named an invalid volume mesh path `{rel}`; the result was not used")));
        }
        let src = results_dir.join(rel);
        let bytes = std::fs::read(&src)
            .map_err(|e| SolveFailure::plain(format!("fea-worker reported success but its volume mesh `{rel}` cannot be read: {e}")))?;
        if let Err(reason) = validate_volume_vtu_bytes(&bytes) {
            return Err(SolveFailure::plain(format!("fea-worker wrote a damaged volume mesh `{rel}` ({reason}); the result was not used")));
        }
        let meta = CommittedVolumeVtu { source_file: rel.to_owned(), byte_len: bytes.len() as u64, sha256: sha256_bytes_hex(&bytes) };
        Ok(VolumeVtuPayload { bytes, meta })
    }

    /// Read and validate the cached volume mesh (`mesh.vtu`) bytes for `solve_hash` in a single read.
    ///
    /// Returns:
    /// - `Ok(Some(bytes))` when `commit.meta.json`, `summary.json`, and `mesh.vtu` are present,
    ///   bound to `solve_hash` and `PROTOCOL_VERSION`, match the recorded byte lengths and SHA-256
    ///   digests, and form a non-empty VTK `UnstructuredGrid` payload.
    /// - `Ok(None)` on a clean cache miss (no cache entry on disk, or a verified committed entry
    ///   that records no volume mesh and has no stray `mesh.vtu`).
    /// - `Err(reason)` when a cache entry is legacy/unverified (missing `commit.meta.json`), has a
    ///   tampered or mismatched `summary.json`, or has a missing, empty, truncated, substituted, or
    ///   stray volume mesh.
    pub fn read_cached_volume_vtu(cache_root: &Path, solve_hash: &str) -> Result<Option<Vec<u8>>, String> {
        if !is_single_path_component(solve_hash) {
            return Err(format!("invalid solve hash `{solve_hash}`"));
        }
        let _lock = lock_cache_read(cache_root);
        let dir = cache_root.join("results").join(solve_hash);

        let any_present = [COMMIT_META_NAME, SUMMARY_NAME, VOLUME_VTU_NAME, LEGACY_VOLUME_VTU_META_NAME, LEGACY_FIELDS_META_NAME]
            .iter()
            .any(|name| dir.join(name).exists());
        if !any_present {
            return Ok(None);
        }

        let (commit, _summary) = read_verified_commit_and_summary(&dir, solve_hash)?;
        match commit.volume_vtu.as_ref() {
            None => {
                if dir.join(VOLUME_VTU_NAME).exists() || dir.join(LEGACY_VOLUME_VTU_META_NAME).exists() {
                    return Err(format!("cached volume mesh `{VOLUME_VTU_NAME}` is not recorded by commit record for `{solve_hash}`"));
                }
                Ok(None)
            }
            Some(vtu_rec) => read_bound_volume_vtu(&dir, solve_hash, vtu_rec).map(Some),
        }
    }

    /// The cached volume mesh for `solve_hash`, if one was exported and passes integrity validation.
    ///
    /// Prefer [`read_cached_volume_vtu`] when exporting bytes so validation and reading happen in
    /// one read without a check-then-read race.
    pub fn cached_volume_vtu(cache_root: &Path, solve_hash: &str) -> Option<PathBuf> {
        read_cached_volume_vtu(cache_root, solve_hash).ok().flatten()?;
        Some(cache_root.join("results").join(solve_hash).join(VOLUME_VTU_NAME))
    }

    /// Publish all files of one solve entry into `<cache_root>/results/<solve_hash>/` under the
    /// exclusive cache lock so concurrent same-job writers and readers never observe torn state,
    /// writing [`COMMIT_META_NAME`] last as the final commit record, then prune oldest cache
    /// entries beyond caps and orphaned job directories older than 1 hour.
    pub(super) fn commit_cache_entry(
        cache_root: &Path,
        solve_hash: &str,
        summary: &WireResultSummary,
        surface_field_bytes: Option<&[u8]>,
        volume_vtu: Option<&VolumeVtuPayload>,
        volume_field_bytes: Option<&[u8]>,
    ) -> Result<(), String> {
        if !is_single_path_component(solve_hash) {
            return Err(format!("invalid solve hash `{solve_hash}`"));
        }
        if summary.protocol_version != PROTOCOL_VERSION || summary.job_id != solve_hash {
            return Err(format!("cannot commit summary for job `{}` under `{solve_hash}`", summary.job_id));
        }
        match (surface_field_bytes.is_some(), summary.surface_field_file.as_deref()) {
            (true, Some(rel)) if rel == SURFACE_FIELD_NAME => {}
            (false, None) => {}
            _ => return Err("cannot commit cache entry: summary `surface_field_file` disagrees with staged surface field".into()),
        }
        match (volume_field_bytes.is_some(), summary.volume_field_file.as_deref()) {
            (true, Some(rel)) if rel == VOLUME_FIELD_NAME => {}
            (false, None) => {}
            _ => return Err("cannot commit cache entry: summary `volume_field_file` disagrees with staged volume field".into()),
        }
        match (volume_vtu, summary.volume_vtu_file.as_deref()) {
            (Some(v), Some(rel)) if rel == v.meta.source_file && v.meta.is_valid() => {}
            (None, None) => {}
            _ => return Err("cannot commit cache entry: summary `volume_vtu_file` disagrees with staged volume mesh".into()),
        }

        let _lock = lock_cache_write(cache_root)?;
        let dir = cache_root.join("results").join(solve_hash);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create cache dir `{}`: {e}", dir.display()))?;

        let summary_bytes = serde_json::to_vec_pretty(summary).map_err(|e| format!("serialize summary: {e}"))?;
        let commit_meta = EntryCommitMeta {
            protocol_version: PROTOCOL_VERSION,
            job_id: solve_hash.to_owned(),
            summary: CachedFileRecord::of(&summary_bytes),
            surface_field: surface_field_bytes.map(CachedFileRecord::of),
            volume_field: volume_field_bytes.map(CachedFileRecord::of),
            volume_vtu: volume_vtu.map(|v| v.meta.clone()),
        };
        let commit_meta_bytes = serde_json::to_vec_pretty(&commit_meta).map_err(|e| format!("serialize cache commit record: {e}"))?;

        // Invalidate any prior commit record before mutating payloads so an interrupted write can
        // never expose a mix of old commit metadata and new files.
        let _ = std::fs::remove_file(dir.join(COMMIT_META_NAME));
        let _ = std::fs::remove_file(dir.join(LEGACY_FIELDS_META_NAME));
        let _ = std::fs::remove_file(dir.join(LEGACY_VOLUME_VTU_META_NAME));

        match surface_field_bytes {
            Some(sf_bytes) => write_file_atomic(&dir, SURFACE_FIELD_NAME, sf_bytes)?,
            None => {
                let _ = std::fs::remove_file(dir.join(SURFACE_FIELD_NAME));
            }
        }
        match volume_field_bytes {
            Some(vf_bytes) => write_file_atomic(&dir, VOLUME_FIELD_NAME, vf_bytes)?,
            None => {
                let _ = std::fs::remove_file(dir.join(VOLUME_FIELD_NAME));
            }
        }
        match volume_vtu {
            Some(vtu) => write_file_atomic(&dir, VOLUME_VTU_NAME, &vtu.bytes)?,
            None => {
                let _ = std::fs::remove_file(dir.join(VOLUME_VTU_NAME));
            }
        }
        write_file_atomic(&dir, SUMMARY_NAME, &summary_bytes)?;
        // Final commit record published last after every required payload and `summary.json`.
        write_file_atomic(&dir, COMMIT_META_NAME, &commit_meta_bytes)?;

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
    ///
    /// Verifies `worker_bin`'s SHA-256 before spawning and again after exit so an in-place binary
    /// swap around or during invocation can never be cached under a stale identity.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn invoke_worker(
        worker_bin: &Path,
        expected_binary_sha256: Option<&str>,
        cache_root: &Path,
        solve_hash: &str,
        job: &WireJob,
        cancel: Option<&CancelHandle>,
        progress: Option<&ProgressSlot>,
    ) -> Result<WorkerRunOutput, SolveFailure> {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err(SolveFailure::cancelled());
        }
        let before_sha = sha256_file_hex(worker_bin).map_err(SolveFailure::plain)?;
        if let Some(expected) = expected_binary_sha256
            && before_sha != expected
        {
            return Err(SolveFailure::plain(format!(
                "fea-worker `{}` changed on disk before running job `{solve_hash}`; retry the solve",
                worker_bin.display()
            )));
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

        let after_sha = sha256_file_hex(worker_bin).map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("fea-worker `{}` could not be verified after running job `{solve_hash}`: {e}", worker_bin.display()))
        })?;
        if after_sha != before_sha {
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(SolveFailure::plain(format!(
                "fea-worker `{}` changed on disk while running job `{solve_hash}`; the result was not cached or used",
                worker_bin.display()
            )));
        }

        let summary_path = results_dir.join("summary.json");
        let summary_bytes = std::fs::read(&summary_path).map_err(|e| {
            let _ = std::fs::remove_dir_all(&job_dir);
            SolveFailure::plain(format!("read worker output `{}`: {e}", summary_path.display()))
        })?;
        let mut summary: WireResultSummary = serde_json::from_slice(&summary_bytes).map_err(|e| {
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
        if summary.job_id != solve_hash {
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(SolveFailure::plain(format!(
                "fea-worker returned summary for job `{}`, expected `{solve_hash}`; the result was not used",
                summary.job_id
            )));
        }

        // A surface field the summary names but that is missing or does not decode is a failed
        // run, never a result without contours (nor a damaged cache entry).
        let (sf, sf_bytes) = match summary.surface_field_file.as_deref() {
            Some(rel) => {
                if !is_plain_rel_path(rel) {
                    let _ = std::fs::remove_dir_all(&job_dir);
                    return Err(SolveFailure::plain(format!("fea-worker named an invalid result file path `{rel}`; the result was not used")));
                }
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

        if sf_bytes.is_some() {
            summary.surface_field_file = Some(SURFACE_FIELD_NAME.to_owned());
        }

        // Validate any requested volume mesh before removing job_dir; cache publication happens
        // atomically under the exclusive cache lock alongside `summary.json` and the final commit
        // record.
        let volume_vtu = match summary.volume_vtu_file.as_deref() {
            Some(rel) => match read_and_validate_volume_vtu(solve_hash, &results_dir, rel) {
                Ok(payload) => Some(payload),
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&job_dir);
                    return Err(err);
                }
            },
            None => None,
        };
        // Read any optional volume result field a filled section cut reads before removing job_dir.
        let volume_field_bytes = summary
            .volume_field_file
            .as_deref()
            .filter(|rel| is_plain_rel_path(rel))
            .and_then(|rel| std::fs::read(results_dir.join(rel)).ok())
            .filter(|bytes| WireVolumeField::from_bytes(bytes).is_ok());
        // Keep `summary.volume_field_file` aligned with the committed cache file name (or `None`
        // when no usable volume field is kept so later reads never miss).
        summary.volume_field_file = volume_field_bytes.as_ref().map(|_| VOLUME_FIELD_NAME.to_owned());

        let _ = std::fs::remove_dir_all(&job_dir);
        Ok(WorkerRunOutput { summary, surface_field: sf, surface_field_bytes: sf_bytes, volume_vtu, volume_field_bytes })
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

/// Probe `fea-worker version --json` directly for a known binary path (cached per `(path, binary_sha256)`).
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_worker_info(worker_bin: &std::path::Path) -> Result<WireWorkerInfo, String> {
    native::probe_worker_info(worker_bin)
}

/// Solver capabilities required by `job` before dispatching it to `fea-worker` (F1).
///
/// Checking these against [`WireWorkerInfo::missing_capabilities`] before launching the worker
/// turns late or cryptic incompatibilities on older binaries into an actionable pre-dispatch error.
#[must_use]
pub fn required_capabilities(job: &WireJob) -> Vec<&'static str> {
    let mut caps = Vec::new();
    match &job.analysis {
        WireAnalysisType::CfdFlow { inlet_face_refs, outlet_face_refs, inlet_faces, outlet_faces, .. } => {
            let has_body_ports = !inlet_face_refs.is_empty()
                || !outlet_face_refs.is_empty()
                || inlet_faces.iter().any(|f| f.contains("::"))
                || outlet_faces.iter().any(|f| f.contains("::"));
            if has_body_ports {
                caps.push(CAP_CFD_BODY_PORTS);
            }
        }
        WireAnalysisType::DropTest { velocity_mode, initial_velocity_m_s, .. }
            if *velocity_mode == Some(WireDropVelocityMode::ReplaceDropHeight) || initial_velocity_m_s.iter().any(|&v| v != 0.0) =>
        {
            caps.push(CAP_DROP_VELOCITY_MODE);
        }
        _ => {}
    }
    if let Some(fatigue) = &job.fatigue {
        if fatigue.constant.is_some() {
            caps.push(CAP_FATIGUE_CONSTANT_LOADS);
        }
        caps.push(CAP_FATIGUE_DESIGN_LIFE_SF);
        if !fatigue.sn_curve.is_empty() || fatigue.mean_stress == WireMeanStressCorrection::SmithWatsonTopper {
            caps.push(CAP_FATIGUE_MEASURED_CURVE);
        }
        if fatigue.notch_material.is_some() {
            caps.push(CAP_FATIGUE_NOTCH_SUPPORT);
        }
        if job.bodies.len() > 1 {
            caps.push(CAP_FATIGUE_PER_BODY);
        }
        if fatigue.scatter.is_some() {
            caps.push(CAP_FATIGUE_SCATTER);
        }
        // Older workers read a compressed point as a pulled one, and give it no mean stress when
        // the other end of the cycle pulls it.
        caps.push(CAP_FATIGUE_SIGNED_STRESS);
        // Older workers call a life infinite for any material below its endurance strength.
        let limits = |b: &WireBody| b.material.has_endurance_limit();
        if !(if job.bodies.is_empty() { job.material.has_endurance_limit() } else { job.bodies.iter().all(limits) }) {
            caps.push(CAP_FATIGUE_STRENGTH_CYCLES);
        }
    }
    let has_offset_shell =
        job.shell.as_ref().is_some_and(|s| s.offset != 0.0) || job.bodies.iter().any(|b| b.shell.as_ref().is_some_and(|s| s.offset != 0.0));
    if has_offset_shell {
        caps.push(CAP_SHELL_OFFSET_END_LOAD);
    }
    if job.analysis.uses_thermal() {
        caps.push(CAP_THERMAL_BOUNDARY_HEAT);
    }
    if job.export_volume_vtu {
        caps.push(CAP_VOLUME_ALIGNED_FIELDS);
    }
    caps
}

/// Verify that `info` speaks [`PROTOCOL_VERSION`] and advertises every capability in
/// [`required_capabilities`] for `job`, returning a structured [`WireErrorCode::ProtocolMismatch`]
/// failure naming the mismatch or missing capability before launching the worker.
///
/// # Errors
/// `info.protocol_version != PROTOCOL_VERSION` or one or more required capabilities are missing.
pub fn check_worker_capabilities(info: &WireWorkerInfo, job: &WireJob) -> Result<(), SolveFailure> {
    if info.protocol_version != PROTOCOL_VERSION {
        return Err(SolveFailure::from_wire(WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::ProtocolMismatch,
            message: format!("fea-worker protocol mismatch: worker reports protocol_version {}, expected {PROTOCOL_VERSION}", info.protocol_version),
            owner: None,
            hint: Some(UPDATE_WORKER_HINT.into()),
            free_motions: Vec::new(),
        }));
    }
    let required = required_capabilities(job);
    let missing = info.missing_capabilities(&required);
    if !missing.is_empty() {
        let noun = if missing.len() == 1 { "capability" } else { "capabilities" };
        let hint = if missing.contains(&CAP_FATIGUE_CONSTANT_LOADS) {
            format!("This solver is too old to keep a load constant while others change in a fatigue study. {UPDATE_WORKER_HINT}")
        } else {
            UPDATE_WORKER_HINT.to_owned()
        };
        return Err(SolveFailure::from_wire(WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::ProtocolMismatch,
            message: format!(
                "fea-worker ({} rev {}) is missing required solver {noun} for this study: {}",
                info.worker_version,
                info.worker_git_rev,
                missing.join(", ")
            ),
            owner: None,
            hint: Some(hint),
            free_motions: Vec::new(),
        }));
    }
    Ok(())
}

/// Probe worker availability, version/protocol handshake, advertised capabilities, and cache directory.
pub fn probe_runtime(explicit_worker: Option<&str>) -> RuntimeProbe {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let worker_bin = native::find_worker_binary(explicit_worker);
        let worker_path = worker_bin.as_ref().map(|p| p.to_string_lossy().into_owned());
        let (worker_info, worker_error) = match worker_bin.as_deref() {
            Some(p) => match native::probe_worker_info(p) {
                Ok(info) => (Some(info), None),
                Err(err) => (None, Some(err)),
            },
            None => (None, None),
        };
        let capabilities = worker_info.as_ref().map(|info| info.capabilities.clone()).unwrap_or_default();
        let missing_capabilities = worker_info
            .as_ref()
            .map(|info| info.missing_capabilities(fx_fea_types::WORKER_CAPABILITIES).into_iter().map(str::to_owned).collect())
            .unwrap_or_default();
        let cache_dir = native::resolve_cache_dir(None).ok().map(|p| p.to_string_lossy().into_owned());
        RuntimeProbe {
            worker_available: worker_info.is_some(),
            worker_path,
            worker_info,
            cache_dir,
            capabilities,
            missing_capabilities,
            worker_error,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_worker;
        RuntimeProbe {
            worker_available: false,
            worker_path: None,
            worker_info: None,
            cache_dir: None,
            capabilities: Vec::new(),
            missing_capabilities: Vec::new(),
            worker_error: None,
        }
    }
}

/// Best-effort worker cache fingerprint combining wire metadata and executable SHA-256
/// (cached per `(path, binary_sha256)`, zero spawns after first probe for an unchanged binary).
#[must_use]
pub fn probe_worker_fingerprint(explicit_worker: Option<&str>) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let bin = native::find_worker_binary(explicit_worker)?;
        native::probe_worker_identity(&bin).ok().map(|(info, sha)| native::format_worker_cache_fingerprint(&info, &sha))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = explicit_worker;
        None
    }
}

/// Resolved worker binary path, handshake metadata, cache fingerprint, and executable SHA-256.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct WorkerIdentity {
    pub(crate) bin: std::path::PathBuf,
    pub(crate) info: WireWorkerInfo,
    pub(crate) fingerprint: String,
    pub(crate) binary_sha256: String,
}

/// Resolve, hash and handshake the worker binary, returning its path, verified [`WireWorkerInfo`],
/// executable-bound cache fingerprint, and raw executable SHA-256, or a structured [`SolveFailure`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn require_worker_identity_full(explicit_worker: Option<&str>) -> Result<WorkerIdentity, SolveFailure> {
    let worker_bin = native::find_worker_binary(explicit_worker).ok_or_else(|| {
        SolveFailure::plain(format!("fea-worker binary not found (pass `worker_bin`, set `{WORKER_BIN_ENV}`, or put `fea-worker` on PATH)"))
    })?;
    match native::probe_worker_identity(&worker_bin) {
        Ok((info, binary_sha256)) => {
            let fingerprint = native::format_worker_cache_fingerprint(&info, &binary_sha256);
            Ok(WorkerIdentity { bin: worker_bin, info, fingerprint, binary_sha256 })
        }
        Err(msg) => {
            if msg.contains("protocol mismatch") {
                Err(SolveFailure::from_wire(WireError {
                    protocol_version: PROTOCOL_VERSION,
                    code: WireErrorCode::ProtocolMismatch,
                    message: msg,
                    owner: None,
                    hint: Some(UPDATE_WORKER_HINT.into()),
                    free_motions: Vec::new(),
                }))
            } else {
                Err(SolveFailure::plain(msg))
            }
        }
    }
}

/// Resolve, hash and handshake the worker binary, returning its path, verified [`WireWorkerInfo`]
/// and executable-bound cache fingerprint, or a structured [`SolveFailure`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn require_worker_identity(explicit_worker: Option<&str>) -> Result<(std::path::PathBuf, WireWorkerInfo, String), SolveFailure> {
    require_worker_identity_full(explicit_worker).map(|id| (id.bin, id.info, id.fingerprint))
}

/// Resolve and handshake the worker binary, returning its verified [`WireWorkerInfo`] or a
/// structured [`SolveFailure`] (with [`WireErrorCode::ProtocolMismatch`] when versions disagree).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn require_worker_info(explicit_worker: Option<&str>) -> Result<(std::path::PathBuf, WireWorkerInfo), SolveFailure> {
    require_worker_identity(explicit_worker).map(|(bin, info, _)| (bin, info))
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

/// Read and validate the cached volume mesh (`mesh.vtu`) bytes for `solve_hash` in a single read.
///
/// Returns `Ok(Some(bytes))` on a verified cache hit, `Ok(None)` on a clean miss, or `Err(reason)`
/// if the cached file or its integrity record is missing, empty, truncated, substituted, or bound
/// to another job.
///
/// # Errors
/// The cache directory cannot be resolved, or a cached volume mesh fails integrity validation.
pub fn load_cached_volume_vtu(solve_hash: &str, explicit_cache_dir: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir)?;
        native::read_cached_volume_vtu(&cache_root, solve_hash)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (solve_hash, explicit_cache_dir);
        Ok(None)
    }
}

/// The cached volume mesh (`mesh.vtu`) for `solve_hash`, if one was exported and passes validation.
///
/// Prefer [`load_cached_volume_vtu`] when reading bytes for export to avoid a check-then-read race.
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

/// Rewrite the request-specific labels of a cached summary (without a surface field) for the
/// request reading it. Prefer [`relabel_cached_result`] whenever a cached [`WireSurfaceField`] is
/// present so qualified face names stay consistent across summaries, warnings, convergence checks,
/// and exports.
pub fn relabel_cached_summary(summary: &mut WireResultSummary, study_id: &str, body_ids: &[String]) {
    relabel_cached_result(summary, None, study_id, body_ids);
}

/// Rewrite every request-specific body and qualified face label across a cached summary and
/// optional [`WireSurfaceField`] for the request reading it (E1).
///
/// Two studies (or one study after a component/body rename) with identical numerics share one
/// cache entry, so the stored `study_id`, per-body ids, `stress_jump.max_jump_faces`, fatigue
/// per-body rows, warnings, thermal boundary labels, and `surface_field.face_names` retain the
/// names of whichever solve wrote the cache entry. `body_ids` are the reader's body ids in solve
/// order; all renames are applied simultaneously (longest prefix first) so swapped body names and
/// body ids that are prefixes of one another never collide.
pub fn relabel_cached_result(summary: &mut WireResultSummary, surface_field: Option<&mut WireSurfaceField>, study_id: &str, body_ids: &[String]) {
    relabel_cached_result_with_bodies(summary, surface_field, study_id, body_ids, None);
}

/// Rewrite qualified face names (`<body id>::<face>`) in a cached [`WireSurfaceField`] given the
/// cached solve's body ids and the reader's current body ids in matching solve order.
pub fn relabel_cached_surface_field(surface_field: &mut WireSurfaceField, old_body_ids: &[String], new_body_ids: &[String]) {
    if old_body_ids.len() != new_body_ids.len() || old_body_ids.is_empty() {
        return;
    }
    if old_body_ids.iter().zip(new_body_ids).all(|(old, new)| old == new) {
        return;
    }
    let mut sorted_pairs: Vec<(String, String)> = old_body_ids.iter().cloned().zip(new_body_ids.iter().cloned()).collect();
    sorted_pairs.sort_by_key(|(old, _)| std::cmp::Reverse(old.len()));
    for face in &mut surface_field.face_names {
        *face = relabel_qualified_face(face, &sorted_pairs);
    }
}

/// Relabel a cached result using `job`'s study id, body ids, and per-body face lists (which also
/// recovers old body prefixes for multi-body studies with empty `body_summaries`, such as CFD).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn relabel_cached_result_for_job(summary: &mut WireResultSummary, surface_field: Option<&mut WireSurfaceField>, job: &WireJob) {
    let body_ids: Vec<String> = job.bodies.iter().map(|b| b.id.clone()).collect();
    let wire_bodies = (!job.bodies.is_empty()).then_some(job.bodies.as_slice());
    relabel_cached_result_with_bodies(summary, surface_field, &job.study_id, &body_ids, wire_bodies);
}

fn relabel_cached_result_with_bodies(
    summary: &mut WireResultSummary,
    surface_field: Option<&mut WireSurfaceField>,
    study_id: &str,
    body_ids: &[String],
    wire_bodies: Option<&[WireBody]>,
) {
    summary.study_id = study_id.to_owned();
    if body_ids.is_empty() {
        return;
    }
    let old_body_ids = if summary.body_summaries.len() == body_ids.len() {
        Some(summary.body_summaries.iter().map(|b| b.id.clone()).collect::<Vec<_>>())
    } else if let Some(fatigue) = summary.fatigue.as_ref().filter(|f| f.body_results.len() == body_ids.len()) {
        Some(fatigue.body_results.iter().map(|b| b.body_name.clone()).collect::<Vec<_>>())
    } else if let Some(sf) = surface_field.as_deref() {
        infer_old_body_ids_from_surface_field(sf, body_ids.len(), wire_bodies)
    } else {
        None
    };
    let Some(old_body_ids) = old_body_ids else {
        return;
    };
    apply_body_renames(summary, surface_field, &old_body_ids, body_ids);
}

/// Recover the cached solve's body ids in solve order from `sf.face_names` when `body_summaries`
/// is empty (for example a multi-body CFD solve). Prefers exact geometry-order face suffix
/// matching when `wire_bodies` is provided, falling back to first-seen `<body id>::` prefix order.
fn infer_old_body_ids_from_surface_field(sf: &WireSurfaceField, expected_count: usize, wire_bodies: Option<&[WireBody]>) -> Option<Vec<String>> {
    if expected_count <= 1 {
        return None;
    }
    if let Some(bodies) = wire_bodies
        && bodies.len() == expected_count
        && let Some(exact) = infer_old_body_ids_from_geometry(sf, bodies)
    {
        return Some(exact);
    }
    let mut prefixes: Vec<String> = Vec::new();
    for face in &sf.face_names {
        if let Some((prefix, _)) = face.split_once("::")
            && !prefixes.iter().any(|p| p == prefix)
        {
            prefixes.push(prefix.to_owned());
        }
    }
    (prefixes.len() == expected_count).then_some(prefixes)
}

fn infer_old_body_ids_from_geometry(sf: &WireSurfaceField, bodies: &[WireBody]) -> Option<Vec<String>> {
    let mut old_ids = Vec::with_capacity(bodies.len());
    let mut offset = 0usize;
    for body in bodies {
        let count = body.geometry.faces.len();
        if count == 0 {
            return None;
        }
        let end = offset.checked_add(count)?;
        let slice = sf.face_names.get(offset..end)?;
        let mut body_prefix: Option<&str> = None;
        for (cached_face, local_face) in slice.iter().zip(&body.geometry.faces) {
            let prefix = cached_face.strip_suffix(local_face.persistent_name.as_str())?.strip_suffix("::")?;
            match body_prefix {
                None => body_prefix = Some(prefix),
                Some(prev) if prev == prefix => {}
                Some(_) => return None,
            }
        }
        old_ids.push(body_prefix?.to_owned());
        offset = end;
    }
    Some(old_ids)
}

/// Rewrite a single qualified face name `<old_id>::<face>` using `sorted_pairs` (all bodies,
/// ordered by descending `old_id.len()` so longer prefixes win and unchanged bodies stay exact).
fn relabel_qualified_face(name: &str, sorted_pairs: &[(String, String)]) -> String {
    for (old_id, new_id) in sorted_pairs {
        if let Some(rest) = name.strip_prefix(old_id.as_str()).and_then(|s| s.strip_prefix("::")) {
            return if old_id == new_id { name.to_owned() } else { format!("{new_id}::{rest}") };
        }
    }
    name.to_owned()
}

fn apply_body_renames(
    summary: &mut WireResultSummary,
    surface_field: Option<&mut WireSurfaceField>,
    old_body_ids: &[String],
    new_body_ids: &[String],
) {
    if old_body_ids.len() != new_body_ids.len() || old_body_ids.is_empty() {
        return;
    }
    let pairs: Vec<(String, String)> = old_body_ids.iter().cloned().zip(new_body_ids.iter().cloned()).collect();
    if pairs.iter().all(|(old, new)| old == new) {
        return;
    }

    if summary.body_summaries.len() == new_body_ids.len() {
        for (body, new_id) in summary.body_summaries.iter_mut().zip(new_body_ids) {
            body.id = new_id.clone();
        }
    }

    if let Some(fatigue) = summary.fatigue.as_mut() {
        if fatigue.body_results.len() == new_body_ids.len() && fatigue.body_results.iter().zip(old_body_ids).all(|(row, old)| row.body_name == *old) {
            for (row, new_id) in fatigue.body_results.iter_mut().zip(new_body_ids) {
                row.body_name = new_id.clone();
            }
        } else {
            for row in &mut fatigue.body_results {
                if let Some((_, new_id)) = pairs.iter().find(|(old, _)| *old == row.body_name) {
                    row.body_name = new_id.clone();
                }
            }
        }
    }

    let mut sorted_pairs = pairs.clone();
    sorted_pairs.sort_by_key(|(old, _)| std::cmp::Reverse(old.len()));

    if let Some(sj) = summary.stress_jump.as_mut() {
        for face in &mut sj.max_jump_faces {
            *face = relabel_qualified_face(face, &sorted_pairs);
        }
        sj.max_jump_faces.sort();
    }

    // Include every body (renamed and unchanged) so longer body ids shadow shorter prefixes when
    // scanning quoted body names and quoted `<body id>::<face>` labels simultaneously.
    let mut text_renames: Vec<(String, String)> = Vec::with_capacity(pairs.len() * 6);
    for (old_id, new_id) in &pairs {
        for (open, close) in [('\'', '\''), ('`', '`'), ('"', '"')] {
            text_renames.push((format!("{open}{old_id}{close}"), format!("{open}{new_id}{close}")));
            text_renames.push((format!("{open}{old_id}::"), format!("{open}{new_id}::")));
        }
    }
    text_renames.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));

    for text in summary.warnings.iter_mut().chain(&mut summary.notes) {
        *text = replace_all_at_once(text, &text_renames);
    }

    if let Some(thermal) = summary.thermal.as_mut() {
        for flow in &mut thermal.boundary_heat_flows {
            let qualified = relabel_qualified_face(&flow.name, &sorted_pairs);
            flow.name = replace_all_at_once(&qualified, &text_renames);
        }
    }

    if let Some(sf) = surface_field {
        for face in &mut sf.face_names {
            *face = relabel_qualified_face(face, &sorted_pairs);
        }
    }
}

/// `text` with every occurrence of each `from` replaced by its `to` in one left-to-right pass:
/// replaced text is never matched again.
fn replace_all_at_once(text: &str, renames: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while !rest.is_empty() {
        for (from, to) in renames {
            if let Some(tail) = rest.strip_prefix(from.as_str()) {
                out.push_str(to);
                rest = tail;
                continue 'scan;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

/// Outcome of [`execute_job_for_fingerprint`], carrying verified fresh volume `.vtu` bytes when
/// produced so callers can publish them without racing a follow-up cache read.
pub(crate) struct ExecutedJob {
    pub(crate) summary: WireResultSummary,
    pub(crate) surface_field: Option<WireSurfaceField>,
    pub(crate) cached: bool,
    pub(crate) volume_vtu_bytes: Option<Vec<u8>>,
}

/// Run a [`WireJob`] through the sidecar cache and out-of-process `fea-worker`, enforcing
/// `expected_fingerprint` (when provided and non-empty) so replacing the worker executable
/// between preparation and invocation can never cache a new solver's result under an old key.
///
/// `require_cache_commit`: a failed cache write fails the solve (an explicit volume export reads
/// its mesh back from the cache entry); otherwise the result is still returned, uncached.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_job_for_fingerprint(
    job: &WireJob,
    solve_hash: &str,
    expected_fingerprint: Option<&str>,
    require_cache_commit: bool,
    explicit_worker: Option<&str>,
    explicit_cache_dir: Option<&str>,
    bypass_cache: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<ExecutedJob, SolveFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cache_root = native::resolve_cache_dir(explicit_cache_dir).map_err(SolveFailure::plain)?;
        if !bypass_cache && let Some((mut cached_summary, mut cached_sf)) = native::read_cached(&cache_root, solve_hash) {
            relabel_cached_result_for_job(&mut cached_summary, cached_sf.as_mut(), job);
            return Ok(ExecutedJob { summary: cached_summary, surface_field: cached_sf, cached: true, volume_vtu_bytes: None });
        }
        let _sync_permit = crate::jobs::try_acquire_sync_slot().map_err(SolveFailure::plain)?;
        let identity = require_worker_identity_full(explicit_worker)?;
        if let Some(expected) = expected_fingerprint
            && !expected.is_empty()
            && identity.fingerprint != expected
        {
            return Err(SolveFailure::plain(format!(
                "fea-worker `{}` changed since study preparation (expected identity `{expected}`, found `{}`); retry the solve",
                identity.bin.display(),
                identity.fingerprint
            )));
        }
        check_worker_capabilities(&identity.info, job)?;
        let output = native::invoke_worker(&identity.bin, Some(&identity.binary_sha256), &cache_root, solve_hash, job, cancel, progress)?;
        let cache_res = native::commit_cache_entry(
            &cache_root,
            solve_hash,
            &output.summary,
            output.surface_field_bytes.as_deref(),
            output.volume_vtu.as_ref(),
            output.volume_field_bytes.as_deref(),
        );
        if require_cache_commit {
            cache_res.map_err(SolveFailure::plain)?;
        }
        Ok(ExecutedJob {
            summary: output.summary,
            surface_field: output.surface_field,
            cached: false,
            volume_vtu_bytes: output.volume_vtu.map(|v| v.bytes),
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (job, solve_hash, expected_fingerprint, require_cache_commit, explicit_worker, explicit_cache_dir, bypass_cache, cancel, progress);
        Err(SolveFailure::plain("sim.solve requires the native fea-worker process and is not available in the browser build yet"))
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
    execute_job_for_fingerprint(job, solve_hash, None, job.export_volume_vtu, explicit_worker, explicit_cache_dir, bypass_cache, cancel, progress)
        .map(|done| (done.summary, done.surface_field, done.cached))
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
                if let Ok(completed) = &outcome {
                    // The panel's exports and reports read this result with the same tolerance.
                    crate::remember_solve_tolerance(session_uid, &study.id, tolerance, cache_dir.as_deref(), &completed.staleness.solve_hash);
                }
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
    use fx_fea_types::WORKER_CAPABILITIES;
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
    fn free_motions_are_named_once() {
        let failure = |message: &str| {
            let motions = vec!["free to slide along X".to_owned(), "free to rotate about Y".to_owned()];
            let wire = WireError {
                protocol_version: fx_fea_types::PROTOCOL_VERSION,
                code: fx_fea_types::WireErrorCode::UnderConstrained,
                message: message.into(),
                owner: None,
                hint: None,
                free_motions: motions,
            };
            SolveFailure { message: String::new(), wire_error: Some(Box::new(wire)) }.to_string()
        };
        assert_eq!(failure("loose: free to slide along X; free to rotate about Y"), "loose: free to slide along X; free to rotate about Y");
        assert_eq!(failure("loose"), "loose (free motions: free to slide along X, free to rotate about Y)");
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

    /// Write `<root>/results/<hash>/` as a committed entry: payload files, `summary.json`, and
    /// finally the separate commit record `commit.meta.json`.
    fn write_entry(root: &std::path::Path, hash: &str, summary: &str, surface: Option<&[u8]>, volume: Option<&[u8]>) -> std::path::PathBuf {
        let entry = root.join("results").join(hash);
        std::fs::create_dir_all(&entry).unwrap();
        if let Some(bytes) = surface {
            std::fs::write(entry.join(native::SURFACE_FIELD_NAME), bytes).unwrap();
        }
        if let Some(bytes) = volume {
            std::fs::write(entry.join(native::VOLUME_FIELD_NAME), bytes).unwrap();
        }
        std::fs::write(entry.join(native::SUMMARY_NAME), summary).unwrap();
        let meta = native::EntryCommitMeta {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            job_id: hash.to_owned(),
            summary: native::CachedFileRecord::of(summary.as_bytes()),
            surface_field: surface.map(native::CachedFileRecord::of),
            volume_field: volume.map(native::CachedFileRecord::of),
            volume_vtu: None,
        };
        std::fs::write(entry.join(native::COMMIT_META_NAME), serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
        entry
    }

    /// The bytes of a small valid surface field whose single face is named `face`.
    fn surface_field_bytes_named(face: &str) -> Vec<u8> {
        WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            face_names: vec![face.into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        }
        .to_bytes()
        .unwrap()
    }

    /// R6 + E2: a damaged cache entry (including altered summary numbers, cleared filenames,
    /// same-length summary edits, or missing/legacy commit records) is a miss, never trusted.
    #[test]
    fn a_damaged_cache_entry_is_not_trusted() {
        let root = temp_root("damaged-cache");
        let hash = hash_name(3);
        let original_summary = summary_json(&hash);
        let entry = write_entry(&root, &hash, &original_summary, Some(&surface_field_bytes()), None);
        let (summary, field) = native::read_cached(&root, &hash).expect("an intact entry is a hit");
        assert_eq!(summary.job_id, hash);
        assert!(field.is_some());
        assert!(native::read_cached_surface_field(&root, &hash).is_some());

        let good = surface_field_bytes();
        std::fs::write(entry.join("surface_field.bin"), &good[..good.len() / 2]).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a truncated surface field is a miss");
        std::fs::remove_file(entry.join("surface_field.bin")).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a missing surface field is a miss");
        std::fs::write(entry.join("surface_field.bin"), &good).unwrap();
        std::fs::write(entry.join("summary.json"), &original_summary[..original_summary.len() / 2]).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a truncated summary is a miss");
        std::fs::write(entry.join("summary.json"), summary_json("another-hash")).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a summary of another solve is a miss");

        // E2: altering summary numbers (different length OR exact same byte length) must be caught.
        let mut forged: serde_json::Value = serde_json::from_str(&original_summary).unwrap();
        forged["max_von_mises_pa"] = serde_json::json!(1.0);
        forged["min_safety_factor"] = serde_json::json!(999.0);
        std::fs::write(entry.join("summary.json"), forged.to_string()).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "an edited summary with invented safety factor is a miss");
        assert!(native::read_cached_surface_field(&root, &hash).is_none(), "surface field read refuses entry with tampered summary");

        let same_len_summary = original_summary.replacen("\"max_von_mises_pa\":1.0", "\"max_von_mises_pa\":9.0", 1);
        assert_eq!(same_len_summary.len(), original_summary.len(), "same-length summary tamper must exercise SHA-256");
        assert_ne!(same_len_summary, original_summary);
        std::fs::write(entry.join("summary.json"), &same_len_summary).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a same-length summary edit is caught by SHA-256");

        // E2: clearing `surface_field_file` in summary.json cannot bypass the surface field check.
        let mut null_sf: serde_json::Value = serde_json::from_str(&original_summary).unwrap();
        null_sf["surface_field_file"] = serde_json::Value::Null;
        std::fs::write(entry.join("summary.json"), null_sf.to_string()).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "clearing surface_field_file in summary.json is a miss");

        // E2: even if the commit record is edited to match a summary with null surface_field_file,
        // disagreement between the commit record's required field inventory and summary.json fails.
        let null_sf_text = null_sf.to_string();
        let bad_inventory = native::EntryCommitMeta {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            job_id: hash.clone(),
            summary: native::CachedFileRecord::of(null_sf_text.as_bytes()),
            surface_field: Some(native::CachedFileRecord::of(&good)),
            volume_field: None,
            volume_vtu: None,
        };
        std::fs::write(entry.join(native::COMMIT_META_NAME), serde_json::to_vec_pretty(&bad_inventory).unwrap()).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "inventory disagreement between commit record and summary is rejected");

        // Restoring the original committed entry hits cleanly again.
        write_entry(&root, &hash, &original_summary, Some(&good), None);
        assert!(native::read_cached(&root, &hash).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// E1 + E2: the summary and field files of a cache entry are bound to it by length and SHA-256
    /// in a separate final commit record. A valid field of another solve put in its place is a
    /// miss, as is a legacy unchecked entry (bare or `fields.meta.json`-only without
    /// `commit.meta.json`); the volume field is checked the same way.
    #[test]
    fn a_valid_field_file_from_another_entry_is_not_trusted() {
        let root = temp_root("substituted-field");
        let hash = hash_name(4);
        let mine = surface_field_bytes_named("Mine");
        let theirs = surface_field_bytes_named("Ours");
        assert_eq!(mine.len(), theirs.len(), "the substitute must pass a length check");
        let volume = WireVolumeField::default().to_bytes().unwrap();
        let mut summary: serde_json::Value = serde_json::from_str(&summary_json(&hash)).unwrap();
        summary["volume_field_file"] = serde_json::json!(native::VOLUME_FIELD_NAME);
        let summary = summary.to_string();
        let entry = write_entry(&root, &hash, &summary, Some(&mine), Some(&volume));
        assert!(native::read_cached(&root, &hash).is_some_and(|(s, _)| s.volume_field_file.is_some()), "the summary names its volume field");
        assert!(native::read_cached(&root, &hash).is_some(), "an intact entry is a hit");
        assert!(native::read_cached_volume_field(&root, &hash).is_some());

        std::fs::write(entry.join(native::SURFACE_FIELD_NAME), &theirs).unwrap();
        assert!(WireSurfaceField::from_bytes(&theirs).is_ok(), "the substitute decodes cleanly");
        assert!(native::read_cached(&root, &hash).is_none(), "a substituted surface field is a miss");
        assert!(native::read_cached_surface_field(&root, &hash).is_none());
        std::fs::write(entry.join(native::SURFACE_FIELD_NAME), &mine).unwrap();
        assert!(native::read_cached(&root, &hash).is_some());

        let other =
            WireVolumeField { positions_m: vec![[1.0, 2.0, 3.0]], displacements_m: vec![[0.0; 3]], ..WireVolumeField::default() }.to_bytes().unwrap();
        std::fs::write(entry.join(native::VOLUME_FIELD_NAME), &other).unwrap();
        assert!(native::read_cached_volume_field(&root, &hash).is_none(), "a substituted volume field is a miss");
        assert!(native::read_cached(&root, &hash).is_none(), "the entry whose volume field was substituted solves again");
        std::fs::write(entry.join(native::VOLUME_FIELD_NAME), &volume[..volume.len() / 2]).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a damaged volume field is a miss too");
        std::fs::write(entry.join(native::VOLUME_FIELD_NAME), &volume).unwrap();
        assert!(native::read_cached(&root, &hash).is_some());
        assert!(native::read_cached_volume_field(&root, &hash).is_some());

        // A commit record of another entry does not vouch for this one's files.
        let other_hash = hash_name(6);
        let other_entry = write_entry(&root, &other_hash, &summary_json(&other_hash), Some(&mine), Some(&volume));
        std::fs::copy(other_entry.join(native::COMMIT_META_NAME), entry.join(native::COMMIT_META_NAME)).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "another entry's commit record is a miss");
        assert!(native::read_cached_volume_field(&root, &hash).is_none());

        // A legacy unchecked entry (missing `commit.meta.json`, even with legacy `fields.meta.json`)
        // is rejected gracefully as a miss so the study solves again.
        std::fs::remove_file(entry.join(native::COMMIT_META_NAME)).unwrap();
        let legacy_fields = serde_json::json!({
            "protocol_version": fx_fea_types::PROTOCOL_VERSION,
            "job_id": hash,
            "surface_field": native::CachedFileRecord::of(&mine),
            "volume_field": native::CachedFileRecord::of(&volume),
        });
        std::fs::write(entry.join(native::LEGACY_FIELDS_META_NAME), serde_json::to_vec_pretty(&legacy_fields).unwrap()).unwrap();
        assert!(native::read_cached(&root, &hash).is_none(), "a legacy fields.meta.json-only entry is a miss");
        assert!(native::read_cached_surface_field(&root, &hash).is_none());
        assert!(native::read_cached_volume_field(&root, &hash).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A2: a shared cache entry keeps the study id and body names of the solve that wrote it;
    /// every read relabels them for the request reading it, and leaves the numbers alone.
    #[test]
    fn a_cached_summary_is_relabelled_for_the_study_reading_it() {
        let mut summary: WireResultSummary = serde_json::from_str(&summary_json("h")).unwrap();
        let body = |id: &str| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 4,
            element_count: 1,
            max_displacement_m: 1e-6,
            max_von_mises_pa: 1.0,
            min_safety_factor: None,
            min_temperature_c: None,
            max_temperature_c: None,
        };
        summary.study_id = "study-a".into();
        summary.body_summaries = vec![body("Plate"), body("Bracket")];
        summary.warnings = vec!["Safety factor unavailable. Check yield strength for stressed body 'Bracket'.".into(), "Bracketing note".into()];
        let numbers = (summary.max_displacement_m, summary.job_id.clone());

        let mut b = summary.clone();
        relabel_cached_summary(&mut b, "study-b", &["Plate".into(), "Bracket (2)".into()]);
        assert_eq!(b.study_id, "study-b");
        assert_eq!(b.body_summaries.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Plate", "Bracket (2)"]);
        assert_eq!(b.warnings[0], "Safety factor unavailable. Check yield strength for stressed body 'Bracket (2)'.");
        assert_eq!(b.warnings[1], "Bracketing note", "only a quoted body name is renamed");
        assert_eq!((b.max_displacement_m, b.job_id.clone()), numbers);

        // Two bodies whose names swapped (a reordered assembly keys the same solve) keep apart.
        let mut swapped = summary.clone();
        swapped.body_summaries = vec![body("Block"), body("Block (2)")];
        swapped.warnings = vec!["bodies 'Block' and 'Block (2)' touch; `Block (2)` is free".into()];
        swapped.notes = vec!["`Block` lands first".into()];
        relabel_cached_summary(&mut swapped, "study-s", &["Block (2)".into(), "Block".into()]);
        assert_eq!(swapped.body_summaries.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Block (2)", "Block"]);
        assert_eq!(swapped.warnings[0], "bodies 'Block (2)' and 'Block' touch; `Block` is free");
        assert_eq!(swapped.notes[0], "`Block (2)` lands first");

        // Per-body summaries that do not line up with the reader's bodies keep their ids.
        let mut c = summary.clone();
        relabel_cached_summary(&mut c, "study-c", &["Plate".into()]);
        assert_eq!(c.study_id, "study-c");
        assert_eq!(c.body_summaries, summary.body_summaries);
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
        let err = native::invoke_worker(worker, None, &root, &hash, &any_job(), cancel, None).expect_err("the run must fail");
        let jobs_left = std::fs::read_dir(root.join("jobs")).map_or(0, |rd| rd.count());
        assert!(native::read_cached(&root, &hash).is_none(), "a failed run must not leave a cache entry");
        assert!(native::read_cached_volume_vtu(&root, &hash).unwrap().is_none(), "a failed run must not leave a cached volume mesh");
        assert!(!root.join("results").join(&hash).exists(), "a failed run must not create a result cache entry");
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

    fn summary_json_with_volume(job_id: &str, volume_vtu_file: Option<&str>) -> String {
        let mut val = serde_json::json!({"protocol_version": fx_fea_types::PROTOCOL_VERSION, "job_id": job_id, "study_id": "s", "node_count": 4,
            "element_count": 1, "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 1e-6,
            "cad_volume_error_rel": null, "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0,
            "max_displacement_m": 1e-6, "max_von_mises_pa": 1.0, "min_safety_factor": null, "applied_force_n": [0.0, 0.0, 0.0],
            "reaction_force_n": [0.0, 0.0, 0.0], "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1,
            "solve_elapsed_ms": 1, "warnings": [], "surface_field_file": "surface_field.bin"});
        if let Some(rel) = volume_vtu_file {
            val["volume_vtu_file"] = serde_json::Value::String(rel.to_owned());
        }
        val.to_string()
    }

    fn sample_volume_vtu(marker: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\"?>\n<!-- {marker} -->\n<VTKFile type=\"UnstructuredGrid\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <UnstructuredGrid>\n    <Piece NumberOfPoints=\"0\" NumberOfCells=\"0\"></Piece>\n  </UnstructuredGrid>\n</VTKFile>\n"
        )
        .into_bytes()
    }

    fn write_verified_volume_entry(root: &std::path::Path, hash: &str, vtu: &[u8]) {
        let entry = root.join("results").join(hash);
        std::fs::create_dir_all(&entry).unwrap();
        let summary_text = summary_json_with_volume(hash, Some(native::VOLUME_VTU_NAME));
        let sf = surface_field_bytes();
        std::fs::write(entry.join(native::SUMMARY_NAME), &summary_text).unwrap();
        std::fs::write(entry.join(native::SURFACE_FIELD_NAME), &sf).unwrap();
        std::fs::write(entry.join(native::VOLUME_VTU_NAME), vtu).unwrap();
        let commit = native::EntryCommitMeta {
            protocol_version: fx_fea_types::PROTOCOL_VERSION,
            job_id: hash.to_owned(),
            summary: native::CachedFileRecord::of(summary_text.as_bytes()),
            surface_field: Some(native::CachedFileRecord::of(&sf)),
            volume_field: None,
            volume_vtu: Some(native::CommittedVolumeVtu {
                source_file: native::VOLUME_VTU_NAME.to_owned(),
                byte_len: vtu.len() as u64,
                sha256: native::sha256_bytes_hex(vtu),
            }),
        };
        std::fs::write(entry.join(native::COMMIT_META_NAME), serde_json::to_vec_pretty(&commit).unwrap()).unwrap();
    }

    /// E1 + E2: cached volume VTU validation verifies the commit record, summary length/SHA-256,
    /// volume length/SHA-256, job binding, and VTK envelope, rejecting empty, truncated,
    /// substituted, tampered-summary, or legacy unverified entries.
    #[test]
    fn recorded_volume_vtu_cache_rejects_empty_truncated_substituted_and_unverified_entries() {
        let root = temp_root("vol-vtu-validation");
        let hash = hash_name(11);
        let other_hash = hash_name(12);
        let good_vtu = sample_volume_vtu("vol-AAAA");
        let same_len_sub = sample_volume_vtu("vol-BBBB");
        assert_eq!(good_vtu.len(), same_len_sub.len());

        // Clean cache miss (no files yet).
        assert_eq!(native::read_cached_volume_vtu(&root, &hash).unwrap(), None);
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // Clean cache miss when a committed entry exists without volume_vtu and no mesh.vtu is present.
        let entry = write_entry(&root, &hash, &summary_json(&hash), Some(&surface_field_bytes()), None);
        assert_eq!(native::read_cached_volume_vtu(&root, &hash).unwrap(), None);

        // Intact recorded entry is a verified hit.
        write_verified_volume_entry(&root, &hash, &good_vtu);
        assert_eq!(native::read_cached_volume_vtu(&root, &hash).unwrap(), Some(good_vtu.clone()));
        assert!(native::cached_volume_vtu(&root, &hash).is_some());

        // 1. Empty file substituted for mesh.vtu.
        std::fs::write(entry.join(native::VOLUME_VTU_NAME), b"").unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("empty"), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // 2. Truncated mesh.vtu.
        std::fs::write(entry.join(native::VOLUME_VTU_NAME), &good_vtu[..good_vtu.len() / 2]).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("length mismatch"), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // 3. Same-length substituted valid VTU.
        std::fs::write(entry.join(native::VOLUME_VTU_NAME), &same_len_sub).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // 4. Both mesh.vtu and commit.meta.json copied from another job (job binding mismatch).
        write_verified_volume_entry(&root, &other_hash, &same_len_sub);
        let other_entry = root.join("results").join(&other_hash);
        std::fs::copy(other_entry.join(native::VOLUME_VTU_NAME), entry.join(native::VOLUME_VTU_NAME)).unwrap();
        std::fs::copy(other_entry.join(native::COMMIT_META_NAME), entry.join(native::COMMIT_META_NAME)).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("belongs to job"), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // 5. Legacy/unverified cache entry missing commit.meta.json (even if legacy mesh.vtu.meta.json exists).
        write_verified_volume_entry(&root, &hash, &good_vtu);
        std::fs::remove_file(entry.join(native::COMMIT_META_NAME)).unwrap();
        let legacy_meta = serde_json::json!({
            "protocol_version": fx_fea_types::PROTOCOL_VERSION,
            "job_id": hash,
            "source_file": native::VOLUME_VTU_NAME,
            "byte_len": good_vtu.len(),
            "sha256": native::sha256_bytes_hex(&good_vtu),
        });
        std::fs::write(entry.join(native::LEGACY_VOLUME_VTU_META_NAME), serde_json::to_vec_pretty(&legacy_meta).unwrap()).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains(native::COMMIT_META_NAME), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());
        let _ = std::fs::remove_file(entry.join(native::LEGACY_VOLUME_VTU_META_NAME));

        // 6. Stray mesh.vtu when committed entry does not record a volume mesh.
        write_entry(&root, &hash, &summary_json(&hash), Some(&surface_field_bytes()), None);
        std::fs::write(entry.join(native::VOLUME_VTU_NAME), &good_vtu).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("not recorded"), "{err}");
        let _ = std::fs::remove_file(entry.join(native::VOLUME_VTU_NAME));

        // 7. Missing mesh.vtu when committed entry records volume_vtu.
        write_verified_volume_entry(&root, &hash, &good_vtu);
        std::fs::remove_file(entry.join(native::VOLUME_VTU_NAME)).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("missing"), "{err}");

        // 8. Tampered summary.json on an otherwise intact volumetric entry is rejected.
        write_verified_volume_entry(&root, &hash, &good_vtu);
        std::fs::write(entry.join(native::SUMMARY_NAME), summary_json(&hash)).unwrap();
        let err = native::read_cached_volume_vtu(&root, &hash).unwrap_err();
        assert!(err.contains("mismatch"), "{err}");
        assert!(native::cached_volume_vtu(&root, &hash).is_none());

        // 9. Hostile solve_hash path traversal is refused.
        assert!(native::read_cached_volume_vtu(&root, "../escape").is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// E1: `invoke_worker` rejects a fresh summary whose `job_id` does not match `solve_hash`, as
    /// well as an empty, truncated, or path-escaping `volume_vtu_file`.
    #[cfg(unix)]
    #[test]
    fn fresh_worker_summary_job_id_and_volume_vtu_are_validated() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let src = temp_root("fresh-job-validation-src");
        let good_sf = surface_field_bytes();
        let good_vtu = sample_volume_vtu("fresh-ok");
        std::fs::write(src.join("surface_field.bin"), &good_sf).unwrap();
        std::fs::write(src.join("good.vtu"), &good_vtu).unwrap();

        // 1. Wrong summary.job_id on an otherwise valid run.
        std::fs::write(src.join("wrong_job.json"), summary_json_with_volume(&hash_name(99), Some("mesh.vtu"))).unwrap();
        let worker = fake_worker(
            "wrong-job-id",
            &format!(
                "mkdir -p \"$2/results\"\ncp '{0}/wrong_job.json' \"$2/results/summary.json\"\ncp '{0}/surface_field.bin' \"$2/results/surface_field.bin\"\ncp '{0}/good.vtu' \"$2/results/mesh.vtu\"",
                src.display()
            ),
        );
        let (err, cleaned) = run_fake("wrong-job-id", &worker, None);
        assert!(err.message.contains("expected"), "{err}");
        assert!(cleaned);

        // 2. Empty mesh.vtu written by worker.
        std::fs::write(src.join("ok_vol.json"), summary_json_with_volume(&hash_name(5), Some("mesh.vtu"))).unwrap();
        std::fs::write(src.join("empty.vtu"), b"").unwrap();
        let worker = fake_worker(
            "empty-vol-vtu",
            &format!(
                "mkdir -p \"$2/results\"\ncp '{0}/ok_vol.json' \"$2/results/summary.json\"\ncp '{0}/surface_field.bin' \"$2/results/surface_field.bin\"\ncp '{0}/empty.vtu' \"$2/results/mesh.vtu\"",
                src.display()
            ),
        );
        let (err, cleaned) = run_fake("empty-vol-vtu", &worker, None);
        assert!(err.message.contains("damaged volume mesh"), "{err}");
        assert!(cleaned);

        // 3. Truncated mesh.vtu written by worker.
        std::fs::write(src.join("trunc.vtu"), &good_vtu[..good_vtu.len() / 2]).unwrap();
        let worker = fake_worker(
            "trunc-vol-vtu",
            &format!(
                "mkdir -p \"$2/results\"\ncp '{0}/ok_vol.json' \"$2/results/summary.json\"\ncp '{0}/surface_field.bin' \"$2/results/surface_field.bin\"\ncp '{0}/trunc.vtu' \"$2/results/mesh.vtu\"",
                src.display()
            ),
        );
        let (err, cleaned) = run_fake("trunc-vol-vtu", &worker, None);
        assert!(err.message.contains("damaged volume mesh"), "{err}");
        assert!(cleaned);

        // 4. Path-traversal volume_vtu_file rejected.
        std::fs::write(src.join("escape_vol.json"), summary_json_with_volume(&hash_name(5), Some("../escape.vtu"))).unwrap();
        let worker = fake_worker(
            "escape-vol-vtu",
            &format!(
                "mkdir -p \"$2/results\"\ncp '{0}/escape_vol.json' \"$2/results/summary.json\"\ncp '{0}/surface_field.bin' \"$2/results/surface_field.bin\"",
                src.display()
            ),
        );
        let (err, cleaned) = run_fake("escape-vol-vtu", &worker, None);
        assert!(err.message.contains("invalid volume mesh path"), "{err}");
        assert!(cleaned);

        // 5. Through `execute_job` with a matching `job.job_id == solve_hash`: a worker returning a
        // mismatched `summary.job_id` is rejected without caching anything, while a worker returning
        // the requested `job_id` commits a verified volume cache entry.
        let exec_cache = temp_root("fresh-job-exec-cache");
        let exec_cache_str = exec_cache.to_string_lossy().into_owned();
        let hash = hash_name(21);
        let mut job = any_job();
        job.job_id = hash.clone();
        job.export_volume_vtu = true;

        let version_json = worker_version_json(PROTOCOL_VERSION, WORKER_CAPABILITIES);
        let mismatch_worker = fake_worker(
            "exec-wrong-job-id",
            &format!(
                "if [ \"$1\" = \"version\" ]; then echo '{version_json}'; exit 0; fi\n\
mkdir -p \"$2/results\"\n\
cp '{0}/wrong_job.json' \"$2/results/summary.json\"\n\
cp '{0}/surface_field.bin' \"$2/results/surface_field.bin\"\n\
cp '{0}/good.vtu' \"$2/results/mesh.vtu\"",
                src.display()
            ),
        );
        let err = execute_job(&job, &hash, Some(&mismatch_worker.to_string_lossy()), Some(&exec_cache_str), true, None, None)
            .expect_err("mismatched summary.job_id must be rejected by execute_job");
        assert!(err.message.contains("expected"), "{err}");
        assert!(load_cached_result(&hash, Some(&exec_cache_str)).is_none());
        assert_eq!(load_cached_volume_vtu(&hash, Some(&exec_cache_str)).unwrap(), None);
        assert!(!exec_cache.join("results").join(&hash).exists());

        let ok_counter = src.join("ok-exec.log");
        let ok_worker =
            counting_fake_worker("exec-good-job-id", "good-job-id", &ok_counter, &src.join("surface_field.bin"), Some(&src.join("good.vtu")), true);
        let (summary, sf, cached) = execute_job(&job, &hash, Some(&ok_worker.to_string_lossy()), Some(&exec_cache_str), true, None, None).unwrap();
        assert!(!cached);
        assert_eq!(summary.job_id, hash);
        assert!(sf.is_some());
        assert_eq!(load_cached_volume_vtu(&hash, Some(&exec_cache_str)).unwrap(), Some(good_vtu.clone()));

        // 6. A cache that cannot keep the entry (`results` is a file, so the entry folder cannot be
        // made): an explicitly requested volume mesh fails the solve, while a mesh asked for only
        // implicitly (every CFD solve) still returns the fresh result and its mesh, uncached.
        let blocked = temp_root("fresh-job-blocked-cache");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("results"), b"not a folder").unwrap();
        let blocked_str = blocked.to_string_lossy().into_owned();
        let ok = ok_worker.to_string_lossy().into_owned();
        let err = execute_job_for_fingerprint(&job, &hash, None, true, Some(&ok), Some(&blocked_str), true, None, None)
            .err()
            .expect("a required cache write that fails must fail the solve");
        assert!(err.message.contains("cache"), "{err}");
        let done = execute_job_for_fingerprint(&job, &hash, None, false, Some(&ok), Some(&blocked_str), true, None, None)
            .expect("an optional cache write that fails must not fail the solve");
        assert!(!done.cached);
        assert_eq!(done.summary.job_id, hash);
        assert_eq!(done.volume_vtu_bytes, Some(good_vtu));
        let _ = std::fs::remove_dir_all(&blocked);

        let _ = std::fs::remove_dir_all(&exec_cache);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[cfg(unix)]
    fn simple_box_doc_and_study() -> (String, fx_fea_types::FeaStudy) {
        let mut s = solidcraft_engine_app::session();
        s.execute("solid.box", &serde_json::json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s.execute(
            "sim.study.create",
            &serde_json::json!({
                "id": "vol-test",
                "name": "Vol Test",
                "body": "Bar",
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [100.0, 0.0, 0.0]}]
            }),
        )
        .unwrap();
        let doc_json = s.doc.to_json();
        let study = crate::load_studies(&s.doc).studies.into_iter().next().unwrap();
        (doc_json, study)
    }

    /// JSON payload returned by a fake worker for `version --json`.
    fn worker_version_json(protocol_version: u32, capabilities: &[&str]) -> String {
        serde_json::to_string(&WireWorkerInfo {
            protocol_version,
            worker_version: "0.1.0".into(),
            worker_git_rev: "760f1b3d".into(),
            fieldcraft_rev: "cd61ee70".into(),
            capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
        })
        .unwrap()
    }

    /// Build a shell fake worker that answers `version --json` and `run <job_dir>`, recording
    /// every `run` invocation as one line in `counter_file`.
    #[cfg(unix)]
    fn counting_fake_worker(
        name: &str,
        tag_comment: &str,
        counter_file: &std::path::Path,
        sf_src: &std::path::Path,
        vtu_src: Option<&std::path::Path>,
        include_vtu_field: bool,
    ) -> std::path::PathBuf {
        let version_json = worker_version_json(PROTOCOL_VERSION, WORKER_CAPABILITIES);
        let vtu_json_field = if include_vtu_field { r#","volume_vtu_file":"mesh.vtu""# } else { "" };
        let copy_vtu = match vtu_src {
            Some(p) => format!("cp '{}' \"$2/results/mesh.vtu\"\n", p.display()),
            None => String::new(),
        };
        let body = format!(
            "# {tag_comment}\n\
if [ \"$1\" = \"version\" ]; then\n\
  echo '{version_json}'\n\
  exit 0\n\
fi\n\
if [ \"$1\" = \"run\" ]; then\n\
  echo run >> '{counter}'\n\
  JOB_ID=$(tr ',' '\\n' < \"$2/request.json\" | sed -n 's/.*\"job_id\":\"\\([^\"]*\\)\".*/\\1/p' | head -n 1)\n\
  mkdir -p \"$2/results\"\n\
  cp '{sf}' \"$2/results/surface_field.bin\"\n\
  {copy_vtu}\
  printf '{{\"protocol_version\":{proto},\"job_id\":\"%s\",\"study_id\":\"vol-test\",\"node_count\":4,\"element_count\":1,\"dof_count\":12,\"equation_count\":12,\"factor_entries\":1,\"mesh_volume_m3\":1e-6,\"cad_volume_error_rel\":null,\"min_scaled_jacobian\":0.5,\"straightened_edges\":0,\"unsnapped_vertices\":0,\"max_displacement_m\":1e-6,\"max_von_mises_pa\":1.0,\"min_safety_factor\":null,\"applied_force_n\":[0.0,0.0,0.0],\"reaction_force_n\":[0.0,0.0,0.0],\"equilibrium_error_rel\":0.0,\"strain_energy_j\":0.0,\"mesh_elapsed_ms\":1,\"solve_elapsed_ms\":1,\"warnings\":[],\"surface_field_file\":\"surface_field.bin\"{vtu_field}}}' \"$JOB_ID\" > \"$2/results/summary.json\"\n\
  exit 0\n\
fi\n\
exit 1",
            counter = counter_file.display(),
            sf = sf_src.display(),
            proto = fx_fea_types::PROTOCOL_VERSION,
            vtu_field = vtu_json_field,
        );
        fake_worker(name, &body)
    }

    #[cfg(unix)]
    fn run_count(counter_file: &std::path::Path) -> usize {
        std::fs::read_to_string(counter_file).map_or(0, |s| s.lines().count())
    }

    /// E1: volumetric `.vtu` export validates cached volume bytes (length, hash, job binding) in a
    /// single read, rejects empty/substituted caches by re-solving once, and returns a clear error
    /// (without writing an empty file) when the fresh solve fails or writes no valid volume mesh.
    #[cfg(unix)]
    #[test]
    fn volumetric_vtu_export_rejects_damaged_cache_and_resolves_once_or_errors() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_box_doc_and_study();
        let root = temp_root("vol-export-e1");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let vtu_good = sample_volume_vtu("authentic-vtu-01");
        let vtu_sub = sample_volume_vtu("tampered!-vtu-99");
        assert_eq!(vtu_good.len(), vtu_sub.len());
        let vtu_src = root.join("good.vtu");
        let counter = root.join("runs.log");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        std::fs::write(&vtu_src, &vtu_good).unwrap();

        let worker = counting_fake_worker("vol-e1-good", "good", &counter, &sf_src, Some(&vtu_src), true);
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        // 1. Initial volumetric export runs worker once and exports authentic bytes.
        let out1 = root.join("out1.vtu");
        let exp1 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out1), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 1);
        assert_eq!(exp1.bytes, vtu_good.len());
        assert_eq!(std::fs::read(&out1).unwrap(), vtu_good);

        // 2. Intact cache serves export without re-solving.
        let out2 = root.join("out2.vtu");
        let exp2 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out2), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 1);
        assert_eq!(exp2.solve_hash, exp1.solve_hash);
        assert_eq!(std::fs::read(&out2).unwrap(), vtu_good);

        // 3. Empty file substituted in cache -> rejected, re-solved ONCE, authentic bytes exported.
        let cached_vtu = cache.join("results").join(&exp1.solve_hash).join(native::VOLUME_VTU_NAME);
        std::fs::write(&cached_vtu, b"").unwrap();
        let out3 = root.join("out3.vtu");
        let exp3 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out3), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 2);
        assert_eq!(exp3.bytes, vtu_good.len());
        assert_eq!(std::fs::read(&out3).unwrap(), vtu_good);

        // 4. Same-length substituted VTU in cache -> rejected, re-solved ONCE, authentic bytes exported.
        std::fs::write(&cached_vtu, &vtu_sub).unwrap();
        let out4 = root.join("out4.vtu");
        let exp4 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out4), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 3);
        assert_eq!(exp4.bytes, vtu_good.len());
        assert_eq!(std::fs::read(&out4).unwrap(), vtu_good);

        // 5. Cross-job substituted VTU + commit record -> rejected, re-solved ONCE, authentic bytes exported.
        let other_hash = hash_name(77);
        write_verified_volume_entry(&cache, &other_hash, &vtu_sub);
        std::fs::copy(cache.join("results").join(&other_hash).join(native::VOLUME_VTU_NAME), &cached_vtu).unwrap();
        std::fs::copy(
            cache.join("results").join(&other_hash).join(native::COMMIT_META_NAME),
            cache.join("results").join(&exp1.solve_hash).join(native::COMMIT_META_NAME),
        )
        .unwrap();
        let out5 = root.join("out5.vtu");
        let exp5 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out5), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 4);
        assert_eq!(exp5.bytes, vtu_good.len());
        assert_eq!(exp5.solve_hash, exp1.solve_hash);
        assert_eq!(std::fs::read(&out5).unwrap(), vtu_good);

        // After recovery, the repaired cache serves the next export without re-solving.
        let out5_hit = root.join("out5_hit.vtu");
        let exp5_hit =
            crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out5_hit), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 4);
        assert_eq!(exp5_hit.solve_hash, exp1.solve_hash);
        assert_eq!(std::fs::read(&out5_hit).unwrap(), vtu_good);

        // 6. Worker that writes an empty volume mesh fails after a single attempt and writes no output.
        let bad_cache = root.join("cache-bad-vtu");
        let bad_cache_str = bad_cache.to_string_lossy().into_owned();
        let empty_src = root.join("empty.vtu");
        std::fs::write(&empty_src, b"").unwrap();
        let bad_counter = root.join("runs-bad.log");
        let bad_worker = counting_fake_worker("vol-e1-empty", "empty", &bad_counter, &sf_src, Some(&empty_src), true);
        let bad_wb = bad_worker.to_string_lossy().into_owned();
        let out_bad = root.join("out_bad.vtu");
        let err = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&bad_wb), Some(&bad_cache_str), Some(&out_bad), true, None, None)
            .expect_err("empty worker volume VTU must fail");
        assert_eq!(run_count(&bad_counter), 1);
        assert!(err.message.contains("damaged volume mesh"), "{err}");
        assert!(!out_bad.exists(), "failed export must not write an empty destination file");

        // 7. Worker that omits volume_vtu_file fails cleanly after a single attempt.
        let no_vtu_counter = root.join("runs-novtu.log");
        let no_vtu_worker = counting_fake_worker("vol-e1-none", "novtu", &no_vtu_counter, &sf_src, None, false);
        let no_vtu_wb = no_vtu_worker.to_string_lossy().into_owned();
        let out_none = root.join("out_none.vtu");
        let err =
            crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&no_vtu_wb), Some(&bad_cache_str), Some(&out_none), true, None, None)
                .expect_err("missing worker volume VTU must fail");
        assert_eq!(run_count(&no_vtu_counter), 1);
        assert!(err.message.contains("wrote no volume mesh"), "{err}");
        assert!(!out_none.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// [`counting_fake_worker`] for a CFD solve. It writes the surface field, the volume field its
    /// summary names (`volume_field.bin`) when `vf_src` is given, and the full volume mesh
    /// (`mesh.vtu`, named by the summary) when `mesh_src` is given and the request asks for it.
    /// Each `run` is one line in `counter_file`; each run also appends `vtu` or `plain` to
    /// `flag_file`, according to whether its `request.json` set `export_volume_vtu`.
    #[cfg(unix)]
    fn counting_cfd_fake_worker(
        name: &str,
        counter_file: &std::path::Path,
        flag_file: &std::path::Path,
        sf_src: &std::path::Path,
        vf_src: Option<&std::path::Path>,
        mesh_src: Option<&std::path::Path>,
    ) -> std::path::PathBuf {
        let version_json = worker_version_json(PROTOCOL_VERSION, WORKER_CAPABILITIES);
        let (copy_vf, vf_json) = match vf_src {
            Some(p) => (format!("cp '{}' \"$2/results/volume_field.bin\"\n", p.display()), r#","volume_field_file":"volume_field.bin""#),
            None => (String::new(), ""),
        };
        let copy_mesh = match mesh_src {
            Some(p) => format!("cp '{}' \"$2/results/mesh.vtu\"\n", p.display()),
            None => String::new(),
        };
        let counter = counter_file.display();
        let flags = flag_file.display();
        let sf = sf_src.display();
        let proto = fx_fea_types::PROTOCOL_VERSION;
        let body = format!(
            "if [ \"$1\" = \"version\" ]; then\n\
  echo '{version_json}'\n\
  exit 0\n\
fi\n\
if [ \"$1\" = \"run\" ]; then\n\
  echo run >> '{counter}'\n\
  JOB_ID=$(tr ',' '\\n' < \"$2/request.json\" | sed -n 's/.*\"job_id\":\"\\([^\"]*\\)\".*/\\1/p' | head -n 1)\n\
  mkdir -p \"$2/results\"\n\
  cp '{sf}' \"$2/results/surface_field.bin\"\n\
  {copy_vf}\
  VTU_FIELD=''\n\
  if grep -q '\"export_volume_vtu\":true' \"$2/request.json\"; then\n\
    echo vtu >> '{flags}'\n\
    {copy_mesh}\
    if [ -f \"$2/results/mesh.vtu\" ]; then VTU_FIELD=',\"volume_vtu_file\":\"mesh.vtu\"'; fi\n\
  else\n\
    echo plain >> '{flags}'\n\
  fi\n\
  printf '{{\"protocol_version\":{proto},\"job_id\":\"%s\",\"study_id\":\"cfd-test\",\"node_count\":4,\"element_count\":1,\"dof_count\":12,\"equation_count\":12,\"factor_entries\":1,\"mesh_volume_m3\":1e-6,\"cad_volume_error_rel\":null,\"min_scaled_jacobian\":0.5,\"straightened_edges\":0,\"unsnapped_vertices\":0,\"max_displacement_m\":1e-6,\"max_von_mises_pa\":1.0,\"min_safety_factor\":null,\"applied_force_n\":[0.0,0.0,0.0],\"reaction_force_n\":[0.0,0.0,0.0],\"equilibrium_error_rel\":0.0,\"strain_energy_j\":0.0,\"mesh_elapsed_ms\":1,\"solve_elapsed_ms\":1,\"warnings\":[],\"surface_field_file\":\"surface_field.bin\"{vf_json}%s}}' \"$JOB_ID\" \"$VTU_FIELD\" > \"$2/results/summary.json\"\n\
  exit 0\n\
fi\n\
exit 1",
        );
        fake_worker(name, &body)
    }

    /// The study with its shell idealization set (the shell backend writes no volume mesh).
    fn shell_study(mut study: fx_fea_types::FeaStudy) -> fx_fea_types::FeaStudy {
        study.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.001, offset: 0.0 });
        study
    }

    /// A CFD study on the simple box (airflow needs no supports or loads).
    fn simple_cfd_doc_and_study() -> (String, fx_fea_types::FeaStudy) {
        let (doc_json, mut study) = simple_box_doc_and_study();
        study.analysis = fx_fea_types::WireAnalysisType::cfd_default();
        study.constraints.clear();
        study.loads.clear();
        (doc_json, study)
    }

    /// A four-node CFD volume field with one tetrahedron: speed, its components and pressure.
    fn cfd_volume_field_bytes() -> Vec<u8> {
        let scalar = |name: &str, values: Vec<f32>| fx_fea_types::WireVolumeScalar { name: name.into(), values };
        WireVolumeField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            displacements_m: vec![[0.0; 3]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![
                scalar(fx_fea_types::FIELD_VELOCITY_MAG, vec![2.0, 1.0, 0.5, 0.0]),
                scalar(fx_fea_types::FIELD_VELOCITY_X, vec![2.0, 1.0, 0.5, 0.0]),
                scalar(fx_fea_types::FIELD_VELOCITY_Y, vec![0.0; 4]),
                scalar(fx_fea_types::FIELD_VELOCITY_Z, vec![0.0; 4]),
                scalar(fx_fea_types::FIELD_PRESSURE, vec![-1.0, 0.0, 0.5, 2.0]),
            ],
        }
        .to_bytes()
        .unwrap()
    }

    /// A CFD result's volume export reads the cached volume field through the normal solve path: a
    /// cache hit runs no worker, and an entry whose volume field is damaged is solved afresh once.
    #[cfg(unix)]
    #[test]
    fn cfd_volumetric_export_reads_the_cached_volume_field_without_a_solve() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_cfd_doc_and_study();
        let root = temp_root("cfd-vol-export");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let vf_src = root.join("volume_field.bin");
        let counter = root.join("runs.log");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        std::fs::write(&vf_src, cfd_volume_field_bytes()).unwrap();
        let flags = root.join("flags.log");
        let worker = counting_cfd_fake_worker("cfd-vol", &counter, &flags, &sf_src, Some(&vf_src), None);
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        // 1. Cold cache: the one solve writes the volume field, and the export reads it as tetrahedra.
        let out1 = root.join("out1.vtu");
        let exp1 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out1), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 1);
        assert!(exp1.volumetric);
        // This worker wrote no full mesh, so the export says it is the coarse section-cut field.
        assert!(exp1.note.as_deref().is_some_and(|n| n.contains("coarse") && n.contains("bypass_cache: true")), "{:?}", exp1.note);
        let xml = std::fs::read_to_string(&out1).unwrap();
        assert!(xml.contains("NumberOfPoints=\"4\" NumberOfCells=\"1\""), "{xml}");
        assert!(xml.contains("Name=\"velocity_mag_m_s\"") && xml.contains("Name=\"pressure_pa\""), "{xml}");
        assert!(xml.contains("Name=\"velocity\" NumberOfComponents=\"3\""), "{xml}");
        assert!(!xml.contains("Mode_") && !xml.contains("Displacement"), "no motion in a CFD volume: {xml}");

        // 2. Warm cache: the same export serves from the cache and runs no worker.
        let out2 = root.join("out2.vtu");
        let exp2 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out2), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 1, "a cached CFD volume export must not run the worker");
        assert_eq!(exp2.solve_hash, exp1.solve_hash);
        assert_eq!(exp2.note, exp1.note, "the coarse fallback keeps its note");
        assert_eq!(std::fs::read(&out2).unwrap(), std::fs::read(&out1).unwrap());

        // 3. A damaged cached volume field is solved afresh once, then served from the repaired cache.
        std::fs::write(cache.join("results").join(&exp1.solve_hash).join(native::VOLUME_FIELD_NAME), b"FXVF-damaged").unwrap();
        let out3 = root.join("out3.vtu");
        let exp3 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out3), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 2);
        assert_eq!(std::fs::read(&out3).unwrap(), std::fs::read(&out1).unwrap());
        assert_eq!(exp3.solve_hash, exp1.solve_hash);
        let out4 = root.join("out4.vtu");
        crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out4), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 2, "the repaired cache serves the next export");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every CFD solve asks the worker for its full volume mesh and the cache keeps it, whether or
    /// not the caller asked; a structural solve asks only when the caller does. The solve key does
    /// not depend on the request. The CFD volume export then reads that cached mesh, with no note
    /// and no run.
    #[cfg(unix)]
    #[test]
    fn cfd_solves_request_the_full_mesh_and_the_export_prefers_it() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (cfd_doc, cfd) = simple_cfd_doc_and_study();
        let (solid_doc, solid) = simple_box_doc_and_study();
        let root = temp_root("cfd-full-mesh");
        let cache_str = root.join("cache").to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let vf_src = root.join("volume_field.bin");
        let mesh_src = root.join("mesh.vtu");
        let counter = root.join("runs.log");
        let flags = root.join("flags.log");
        let full = sample_volume_vtu("cfd-full-mesh-01");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        std::fs::write(&vf_src, cfd_volume_field_bytes()).unwrap();
        std::fs::write(&mesh_src, &full).unwrap();
        let worker = counting_cfd_fake_worker("cfd-full-mesh", &counter, &flags, &sf_src, Some(&vf_src), Some(&mesh_src));
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();
        let flag_lines = || std::fs::read_to_string(&flags).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<String>>();

        // 1. A plain CFD solve (no volumetric request) asks for the mesh, and the cache keeps it.
        let prepared = crate::prepare_study(&cfd_doc, &cfd, tol, Some(&wb), None).unwrap();
        let done = crate::solve_prepared(&prepared, &cfd, Some(&wb), Some(&cache_str), false, false, None, None).unwrap();
        assert_eq!(flag_lines(), ["vtu"], "a CFD solve requests the volume mesh");
        assert_eq!(done.summary.volume_vtu_file.as_deref(), Some("mesh.vtu"));
        assert_eq!(load_cached_volume_vtu(&done.staleness.solve_hash, Some(&cache_str)).unwrap(), Some(full.clone()));

        // 2. Asking explicitly changes nothing: the same key, served from the cache, no run.
        let asked = crate::solve_prepared(&prepared, &cfd, Some(&wb), Some(&cache_str), false, true, None, None).unwrap();
        assert_eq!(asked.staleness.solve_hash, done.staleness.solve_hash, "the request is not part of the solve key");
        assert!(asked.cached);
        assert_eq!(run_count(&counter), 1);

        // 3. The volume export prefers the cached full mesh: no run, no note, the mesh's own bytes.
        let out = root.join("full.vtu");
        let exp = crate::export_vtu::export_study_vtu(&cfd_doc, &cfd, tol, Some(&wb), Some(&cache_str), Some(&out), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 1, "a cached full mesh is not solved again");
        assert_eq!(exp.note, None, "the full grid carries no note");
        assert_eq!(std::fs::read(&out).unwrap(), full);

        // 4. A structural solve asks for no mesh unless the caller does (bypassing the cache runs it).
        let sprep = crate::prepare_study(&solid_doc, &solid, tol, Some(&wb), None).unwrap();
        crate::solve_prepared(&sprep, &solid, Some(&wb), Some(&cache_str), false, false, None, None).unwrap();
        assert_eq!(flag_lines(), ["vtu", "plain"]);
        crate::solve_prepared(&sprep, &solid, Some(&wb), Some(&cache_str), true, true, None, None).unwrap();
        assert_eq!(flag_lines(), ["vtu", "plain", "vtu"], "a structural solve asks when asked");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A full mesh that is damaged in the cache is solved afresh once, which rewrites it: the export
    /// returns the authentic mesh, and the repaired cache serves the next export.
    #[cfg(unix)]
    #[test]
    fn cfd_volumetric_export_repairs_a_damaged_full_mesh_with_one_solve() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_cfd_doc_and_study();
        let root = temp_root("cfd-mesh-repair");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let vf_src = root.join("volume_field.bin");
        let mesh_src = root.join("mesh.vtu");
        let counter = root.join("runs.log");
        let flags = root.join("flags.log");
        let full = sample_volume_vtu("cfd-repair-01");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        std::fs::write(&vf_src, cfd_volume_field_bytes()).unwrap();
        std::fs::write(&mesh_src, &full).unwrap();
        let worker = counting_cfd_fake_worker("cfd-repair", &counter, &flags, &sf_src, Some(&vf_src), Some(&mesh_src));
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        let prepared = crate::prepare_study(&doc_json, &study, tol, Some(&wb), None).unwrap();
        let done = crate::solve_prepared(&prepared, &study, Some(&wb), Some(&cache_str), false, false, None, None).unwrap();
        assert_eq!(run_count(&counter), 1);
        std::fs::write(cache.join("results").join(&done.staleness.solve_hash).join(native::VOLUME_VTU_NAME), b"damaged mesh").unwrap();

        let out1 = root.join("repaired.vtu");
        let exp1 = crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out1), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 2, "one fresh solve rewrites the damaged mesh");
        assert_eq!(std::fs::read(&out1).unwrap(), full);
        assert_eq!(exp1.note, None);

        let out2 = root.join("after.vtu");
        crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out2), true, None, None).unwrap();
        assert_eq!(run_count(&counter), 2, "the repaired cache serves the next export");
        assert_eq!(std::fs::read(&out2).unwrap(), full);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A shell study has no volume mesh: its volumetric export is refused before any solve.
    #[cfg(unix)]
    #[test]
    fn shell_study_volumetric_export_is_refused_before_any_solve() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_box_doc_and_study();
        let shell = shell_study(study.clone());
        assert!(crate::export_vtu::is_shell_study(&shell));
        assert!(!crate::export_vtu::is_shell_study(&study));
        let root = temp_root("shell-vol-refuse");
        let cache_str = root.join("cache").to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        let counter = root.join("runs.log");
        let flags = root.join("flags.log");
        let worker = counting_cfd_fake_worker("shell-vol", &counter, &flags, &sf_src, None, None);
        let wb = worker.to_string_lossy().into_owned();
        let out = root.join("out.vtu");
        let err = crate::export_vtu::export_study_vtu(
            &doc_json,
            &shell,
            crate::default_exchange_tolerance(),
            Some(&wb),
            Some(&cache_str),
            Some(&out),
            true,
            None,
            None,
        )
        .expect_err("a shell study has no volume mesh");
        assert!(err.message.contains("A shell study has no volume mesh; export the surface .vtu instead"), "{err}");
        assert_eq!(run_count(&counter), 0, "refused before any solve");
        assert!(!out.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `all_frames`: one surface `.vtu` per frame beside a `.pvd` collection that lists them with
    /// their physical times; a repeated export is served from the cache.
    #[cfg(unix)]
    #[test]
    fn all_frames_export_writes_one_vtu_per_frame_beside_a_pvd_collection() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_box_doc_and_study();
        let root = temp_root("all-frames-export");
        let cache_str = root.join("cache").to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let frame = |label: &str| fx_fea_types::SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0; 3]; 3],
            max_displacement_m: 0.0,
            fields: Vec::new(),
            value: None,
            sample_index: None,
        };
        let series = WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            face_names: vec!["F".into()],
            element_edges: Vec::new(),
            frames: vec![frame("t = 0.5 s"), frame("t = 1 s"), frame("t = 1.5 s")],
        };
        std::fs::write(&sf_src, series.to_bytes().unwrap()).unwrap();
        let counter = root.join("runs.log");
        let worker = counting_fake_worker("all-frames", "series", &counter, &sf_src, None, false);
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        let out = root.join("series").join("drop.pvd");
        let exp = crate::export_vtu::export_study_vtu_series(&doc_json, &study, tol, Some(&wb), Some(&cache_str), Some(&out), None, None).unwrap();
        assert_eq!(exp.path, out);
        assert_eq!(exp.frames, 3);
        assert_eq!(run_count(&counter), 1);
        let pvd = std::fs::read_to_string(&out).unwrap();
        assert!(pvd.starts_with("<?xml version=\"1.0\"?>") && pvd.contains("<VTKFile type=\"Collection\""), "{pvd}");
        assert_eq!(pvd.matches("<DataSet ").count(), 3);
        let mut total = pvd.len();
        for (k, t) in ["0.5", "1", "1.5"].iter().enumerate() {
            let name = format!("drop_{k:04}.vtu");
            assert!(pvd.contains(&format!("timestep=\"{t}\" group=\"\" part=\"0\" file=\"{name}\"")), "{pvd}");
            let text = std::fs::read_to_string(out.with_file_name(&name)).unwrap();
            assert!(text.contains("frame_index") && text.contains(&format!("Frame: t = {}", t.trim_end_matches(" s"))), "{text}");
            total += text.len();
        }
        assert_eq!(exp.bytes, total, "the byte count covers every file written");

        // The same study again, to the default folder: served from the cache, no second run.
        let again = crate::export_vtu::export_study_vtu_series(&doc_json, &study, tol, Some(&wb), Some(&cache_str), None, None, None).unwrap();
        assert_eq!(run_count(&counter), 1);
        assert_eq!(again.frames, 3);
        assert_eq!(again.path.extension().and_then(|e| e.to_str()), Some("pvd"));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), pvd, "the earlier collection is untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// F1: two different worker executables built from the same Git revision produce distinct
    /// cache fingerprints and solve keys (no cross-build cache reuse), overwriting the same path
    /// in place immediately updates the fingerprint, and an unverifiable worker never hits cache.
    #[cfg(unix)]
    #[test]
    fn worker_executable_identity_distinguishes_rebuilds_from_same_revision() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_box_doc_and_study();
        let root = temp_root("worker-identity-f1");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        let counter_a = root.join("runs-a.log");
        let counter_b = root.join("runs-b.log");

        // Two distinct worker executables reporting the EXACT same WireWorkerInfo / Git revision.
        let worker_a = counting_fake_worker("f1-build-a", "build-AAAA", &counter_a, &sf_src, None, false);
        let worker_b = counting_fake_worker("f1-build-b", "build-BBBB", &counter_b, &sf_src, None, false);
        let wb_a = worker_a.to_string_lossy().into_owned();
        let wb_b = worker_b.to_string_lossy().into_owned();

        let info_a = probe_worker_info(&worker_a).unwrap();
        let info_b = probe_worker_info(&worker_b).unwrap();
        assert_eq!(info_a, info_b, "both builds report the same wire metadata and git revision");

        let fp_a = probe_worker_fingerprint(Some(&wb_a)).unwrap();
        let fp_b = probe_worker_fingerprint(Some(&wb_b)).unwrap();
        assert_ne!(fp_a, fp_b, "distinct executable bytes must produce distinct cache fingerprints");
        assert!(fp_a.contains(":bin:") && fp_b.contains(":bin:"), "{fp_a} / {fp_b}");

        let tol = crate::default_exchange_tolerance();
        let done_a = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb_a), Some(&cache_str), false, None, None).unwrap();
        assert!(!done_a.cached);
        assert_eq!(run_count(&counter_a), 1);

        // Build A hits its own cache; Build B (same HEAD, different binary) must NOT reuse Build A's cache.
        match crate::check_study_status(&doc_json, &study, tol, Some(&wb_a), Some(&cache_str)) {
            CheckOutcome::CacheHit(hit) => assert_eq!(hit.staleness.solve_hash, done_a.staleness.solve_hash),
            other => panic!("expected cache hit for build A, got {other:?}"),
        }
        let hash_b = match crate::check_study_status(&doc_json, &study, tol, Some(&wb_b), Some(&cache_str)) {
            CheckOutcome::Stale { keys } => keys.solve_hash,
            other => panic!("build B must not reuse build A's cache, got {other:?}"),
        };
        assert_ne!(done_a.staleness.solve_hash, hash_b);

        let done_b = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb_b), Some(&cache_str), false, None, None).unwrap();
        assert!(!done_b.cached);
        assert_eq!(done_b.staleness.solve_hash, hash_b);
        assert_eq!(run_count(&counter_b), 1);

        // Overwriting the exact same binary path in place (same byte length, same version JSON)
        // must immediately change its cache fingerprint.
        let inplace = counting_fake_worker("f1-inplace", "inplace-11", &counter_a, &sf_src, None, false);
        let inplace_str = inplace.to_string_lossy().into_owned();
        let fp_before = probe_worker_fingerprint(Some(&inplace_str)).unwrap();
        let updated_bytes = std::fs::read(&inplace).unwrap();
        let updated_text = String::from_utf8(updated_bytes).unwrap().replacen("inplace-11", "inplace-22", 1);
        let tmp_inplace = inplace.with_extension("new");
        std::fs::write(&tmp_inplace, updated_text).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_inplace, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::rename(&tmp_inplace, &inplace).unwrap();
        let fp_after = probe_worker_fingerprint(Some(&inplace_str)).unwrap();
        assert_ne!(fp_before, fp_after, "in-place rebuild must invalidate cached worker identity");

        // Missing/unverifiable worker must never return a fingerprint or reuse a cache entry.
        let missing = root.join("no-such-worker");
        let missing_str = missing.to_string_lossy().into_owned();
        assert!(probe_worker_fingerprint(Some(&missing_str)).is_none());
        assert!(require_worker_identity(Some(&missing_str)).is_err());
        if let CheckOutcome::Stale { keys } = crate::check_study_status(&doc_json, &study, tol, Some(&missing_str), Some(&cache_str)) {
            // Even if a cache entry exists under the empty-fingerprint hash, an unverifiable worker must not hit it.
            let forged_dir = cache.join("results").join(&keys.solve_hash);
            std::fs::create_dir_all(&forged_dir).unwrap();
            std::fs::write(forged_dir.join("summary.json"), summary_json(&keys.solve_hash)).unwrap();
            std::fs::write(forged_dir.join("surface_field.bin"), surface_field_bytes()).unwrap();
            assert!(
                matches!(crate::check_study_status(&doc_json, &study, tol, Some(&missing_str), Some(&cache_str)), CheckOutcome::Stale { .. }),
                "unverifiable worker must never return CacheHit"
            );
        } else {
            panic!("expected Stale for missing worker");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    /// F1: replacing the worker executable between `prepare_study` and `solve_prepared` (or while
    /// a worker invocation is running) cannot execute or cache the new binary under the old
    /// solver identity.
    #[cfg(unix)]
    #[test]
    fn executable_replacement_between_prepare_and_invocation_cannot_cache_under_old_identity() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        use std::os::unix::fs::PermissionsExt;

        let (doc_json, study) = simple_box_doc_and_study();
        let root = temp_root("worker-replace-f1");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let vtu_a = sample_volume_vtu("solver-build-A");
        let vtu_b = sample_volume_vtu("solver-build-B");
        let vtu_a_src = root.join("a.vtu");
        let vtu_b_src = root.join("b.vtu");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();
        std::fs::write(&vtu_a_src, &vtu_a).unwrap();
        std::fs::write(&vtu_b_src, &vtu_b).unwrap();

        let counter_a = root.join("runs-a.log");
        let counter_b = root.join("runs-b.log");
        let worker_path = counting_fake_worker("f1-swap-slot", "slot-build-A", &counter_a, &sf_src, Some(&vtu_a_src), true);
        let wb = worker_path.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        // 1. Prepare under build A, then atomically replace the executable with build B (same
        // wire metadata / git rev, different executable bytes) before invoking.
        let prepared = crate::prepare_study(&doc_json, &study, tol, Some(&wb), None).unwrap();
        let old_hash = prepared.staleness(&study).solve_hash;

        let worker_b_template = counting_fake_worker("f1-swap-b-src", "slot-build-B", &counter_b, &sf_src, Some(&vtu_b_src), true);
        let staged = worker_path.with_extension("next");
        std::fs::copy(&worker_b_template, &staged).unwrap();
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&staged, &worker_path).unwrap();

        let err = crate::solve_prepared(&prepared, &study, Some(&wb), Some(&cache_str), false, false, None, None)
            .expect_err("solve_prepared must refuse a worker binary replaced since prepare_study");
        assert!(err.message.contains("changed since study preparation"), "{err}");
        assert_eq!(run_count(&counter_a), 0);
        assert_eq!(run_count(&counter_b), 0, "replaced binary must not even be spawned under the old key");
        assert!(load_cached_result(&old_hash, Some(&cache_str)).is_none());

        let err_vol = crate::solve_prepared_volume_vtu(&prepared, &study, Some(&wb), Some(&cache_str), true, None, None)
            .expect_err("volumetric solve_prepared must also refuse a replaced worker binary");
        assert!(err_vol.message.contains("changed since study preparation"), "{err_vol}");
        assert_eq!(run_count(&counter_b), 0);
        assert_eq!(load_cached_volume_vtu(&old_hash, Some(&cache_str)).unwrap(), None);

        // Re-preparing picks up build B's own solve hash and succeeds cleanly.
        let done_b = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert_ne!(done_b.staleness.solve_hash, old_hash);
        assert_eq!(run_count(&counter_b), 1);
        assert!(load_cached_result(&old_hash, Some(&cache_str)).is_none());

        // 2. Deterministic mid-invocation replacement: a worker binary replaced on disk while
        // `run` is executing must never cache its output under the pre-swap solve hash.
        let version_json = worker_version_json(PROTOCOL_VERSION, WORKER_CAPABILITIES);
        let replacement_script = root.join("self-swap-replacement.sh");
        std::fs::write(&replacement_script, format!("#!/bin/sh\n# replaced-body\necho '{version_json}'\n")).unwrap();
        std::fs::set_permissions(&replacement_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let self_swap_body = format!(
            "# original-body\n\
if [ \"$1\" = \"version\" ]; then\n\
  echo '{version_json}'\n\
  exit 0\n\
fi\n\
if [ \"$1\" = \"run\" ]; then\n\
  JOB_ID=$(tr ',' '\\n' < \"$2/request.json\" | sed -n 's/.*\"job_id\":\"\\([^\"]*\\)\".*/\\1/p' | head -n 1)\n\
  mkdir -p \"$2/results\"\n\
  cp '{sf}' \"$2/results/surface_field.bin\"\n\
  cp '{vtu}' \"$2/results/mesh.vtu\"\n\
  printf '{{\"protocol_version\":{proto},\"job_id\":\"%s\",\"study_id\":\"vol-test\",\"node_count\":4,\"element_count\":1,\"dof_count\":12,\"equation_count\":12,\"factor_entries\":1,\"mesh_volume_m3\":1e-6,\"cad_volume_error_rel\":null,\"min_scaled_jacobian\":0.5,\"straightened_edges\":0,\"unsnapped_vertices\":0,\"max_displacement_m\":1e-6,\"max_von_mises_pa\":1.0,\"min_safety_factor\":null,\"applied_force_n\":[0.0,0.0,0.0],\"reaction_force_n\":[0.0,0.0,0.0],\"equilibrium_error_rel\":0.0,\"strain_energy_j\":0.0,\"mesh_elapsed_ms\":1,\"solve_elapsed_ms\":1,\"warnings\":[],\"surface_field_file\":\"surface_field.bin\",\"volume_vtu_file\":\"mesh.vtu\"}}' \"$JOB_ID\" > \"$2/results/summary.json\"\n\
  cp '{repl}' \"$0.swap\"\n\
  chmod 755 \"$0.swap\"\n\
  mv \"$0.swap\" \"$0\"\n\
  exit 0\n\
fi\n\
exit 1",
            sf = sf_src.display(),
            vtu = vtu_a_src.display(),
            proto = fx_fea_types::PROTOCOL_VERSION,
            repl = replacement_script.display(),
        );
        let self_swap_worker = fake_worker("f1-self-swap", &self_swap_body);
        let self_swap_wb = self_swap_worker.to_string_lossy().into_owned();
        let mid_cache = root.join("mid-cache");
        let mid_cache_str = mid_cache.to_string_lossy().into_owned();
        let mid_prepared = crate::prepare_study(&doc_json, &study, tol, Some(&self_swap_wb), None).unwrap();
        let mid_hash = mid_prepared.staleness(&study).solve_hash;
        let mid_out = root.join("mid_out.vtu");

        let mid_err =
            crate::export_vtu::export_study_vtu(&doc_json, &study, tol, Some(&self_swap_wb), Some(&mid_cache_str), Some(&mid_out), true, None, None)
                .expect_err("mid-run worker executable replacement must fail without caching");
        assert!(mid_err.message.contains("changed on disk while running"), "{mid_err}");
        assert!(!mid_out.exists(), "failed export must not publish a file");
        assert!(load_cached_result(&mid_hash, Some(&mid_cache_str)).is_none());
        assert_eq!(load_cached_volume_vtu(&mid_hash, Some(&mid_cache_str)).unwrap(), None);
        assert_eq!(std::fs::read_dir(mid_cache.join("jobs")).map_or(0, |rd| rd.count()), 0, "job dir must be cleaned up");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// E1: concurrent same-job commits (volumetric with distinct payloads, non-volumetric, and
    /// readers) never produce torn `mesh.vtu` / `mesh.vtu.meta.json` / `summary.json` state, and
    /// a volumetric export racing a non-volumetric solve still publishes its authentic bytes.
    #[cfg(unix)]
    #[test]
    fn concurrent_same_job_writes_keep_volume_cache_consistent() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let root = temp_root("concurrent-same-job-e1");
        let cache = root.join("cache");
        let hash = hash_name(33);
        let sf = surface_field_bytes();
        let vtu_a = sample_volume_vtu("concurrent-A-01");
        let vtu_b = sample_volume_vtu("concurrent-B-02");
        assert_eq!(vtu_a.len(), vtu_b.len());

        let sum_vol: WireResultSummary = serde_json::from_str(&summary_json_with_volume(&hash, Some(native::VOLUME_VTU_NAME))).unwrap();
        let sum_plain: WireResultSummary = serde_json::from_str(&summary_json(&hash)).unwrap();
        let payload_for = |bytes: &[u8]| native::VolumeVtuPayload {
            bytes: bytes.to_vec(),
            meta: native::CommittedVolumeVtu {
                source_file: native::VOLUME_VTU_NAME.to_owned(),
                byte_len: bytes.len() as u64,
                sha256: native::sha256_bytes_hex(bytes),
            },
        };

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(5));
        let mut handles = Vec::new();
        for tid in 0..3usize {
            let cache = cache.clone();
            let hash = hash.clone();
            let sf = sf.clone();
            let sum_vol = sum_vol.clone();
            let sum_plain = sum_plain.clone();
            let payload_a = payload_for(&vtu_a);
            let payload_b = payload_for(&vtu_b);
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for iter in 0..20usize {
                    match (tid + iter) % 3 {
                        0 => native::commit_cache_entry(&cache, &hash, &sum_vol, Some(&sf), Some(&payload_a), None).unwrap(),
                        1 => native::commit_cache_entry(&cache, &hash, &sum_vol, Some(&sf), Some(&payload_b), None).unwrap(),
                        _ => native::commit_cache_entry(&cache, &hash, &sum_plain, Some(&sf), None, None).unwrap(),
                    }
                }
            }));
        }
        for _ in 0..2usize {
            let cache = cache.clone();
            let hash = hash.clone();
            let vtu_a = vtu_a.clone();
            let vtu_b = vtu_b.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..40usize {
                    match native::read_cached_volume_vtu(&cache, &hash) {
                        Ok(Some(bytes)) => assert!(bytes == vtu_a || bytes == vtu_b, "unexpected VTU bytes"),
                        Ok(None) => {}
                        Err(reason) => panic!("concurrent same-job read observed torn cache state: {reason}"),
                    }
                    if let Some((sum, field)) = native::read_cached(&cache, &hash) {
                        assert_eq!(sum.job_id, hash);
                        assert!(field.is_some());
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(native::read_cached(&cache, &hash).is_some());
        assert!(native::read_cached_volume_vtu(&cache, &hash).is_ok());

        // End-to-end race: volumetric export running concurrently with non-volumetric `bypass_cache`
        // solves for the exact same study (using a worker that honors `export_volume_vtu` in
        // `request.json`) still publishes authentic VTU bytes every time and leaves cache valid.
        let (doc_json, study) = simple_box_doc_and_study();
        let e2e_cache = root.join("e2e-cache");
        let e2e_cache_str = e2e_cache.to_string_lossy().into_owned();
        let sf_src = root.join("sf.bin");
        let vtu_src = root.join("good.vtu");
        std::fs::write(&sf_src, &sf).unwrap();
        std::fs::write(&vtu_src, &vtu_a).unwrap();

        let version_json = worker_version_json(PROTOCOL_VERSION, WORKER_CAPABILITIES);
        let mode_aware_body = format!(
            "if [ \"$1\" = \"version\" ]; then echo '{version_json}'; exit 0; fi\n\
if [ \"$1\" = \"run\" ]; then\n\
  JOB_ID=$(tr ',' '\\n' < \"$2/request.json\" | sed -n 's/.*\"job_id\":\"\\([^\"]*\\)\".*/\\1/p' | head -n 1)\n\
  mkdir -p \"$2/results\"\n\
  cp '{sf}' \"$2/results/surface_field.bin\"\n\
  VTU_FIELD=''\n\
  if grep -q '\"export_volume_vtu\":true' \"$2/request.json\"; then\n\
    cp '{vtu}' \"$2/results/mesh.vtu\"\n\
    VTU_FIELD=',\"volume_vtu_file\":\"mesh.vtu\"'\n\
  fi\n\
  printf '{{\"protocol_version\":{proto},\"job_id\":\"%s\",\"study_id\":\"vol-test\",\"node_count\":4,\"element_count\":1,\"dof_count\":12,\"equation_count\":12,\"factor_entries\":1,\"mesh_volume_m3\":1e-6,\"cad_volume_error_rel\":null,\"min_scaled_jacobian\":0.5,\"straightened_edges\":0,\"unsnapped_vertices\":0,\"max_displacement_m\":1e-6,\"max_von_mises_pa\":1.0,\"min_safety_factor\":null,\"applied_force_n\":[0.0,0.0,0.0],\"reaction_force_n\":[0.0,0.0,0.0],\"equilibrium_error_rel\":0.0,\"strain_energy_j\":0.0,\"mesh_elapsed_ms\":1,\"solve_elapsed_ms\":1,\"warnings\":[],\"surface_field_file\":\"surface_field.bin\"%s}}' \"$JOB_ID\" \"$VTU_FIELD\" > \"$2/results/summary.json\"\n\
  exit 0\n\
fi\n\
exit 1",
            sf = sf_src.display(),
            vtu = vtu_src.display(),
            proto = fx_fea_types::PROTOCOL_VERSION,
        );
        let race_worker = fake_worker("e1-race-mode-aware", &mode_aware_body);
        let vol_wb = race_worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();
        let prepared = crate::prepare_study(&doc_json, &study, tol, Some(&vol_wb), None).unwrap();
        let race_hash = prepared.staleness(&study).solve_hash;

        let e2e_barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let t_vol = {
            let doc_json = doc_json.clone();
            let study = study.clone();
            let vol_wb = vol_wb.clone();
            let e2e_cache_str = e2e_cache_str.clone();
            let out_dir = root.clone();
            let vtu_a = vtu_a.clone();
            let e2e_barrier = e2e_barrier.clone();
            std::thread::spawn(move || {
                e2e_barrier.wait();
                for i in 0..4usize {
                    let out = out_dir.join(format!("race-out-{i}.vtu"));
                    let exp = crate::export_vtu::export_study_vtu(
                        &doc_json,
                        &study,
                        tol,
                        Some(&vol_wb),
                        Some(&e2e_cache_str),
                        Some(&out),
                        true,
                        None,
                        None,
                    )
                    .unwrap();
                    assert_eq!(exp.bytes, vtu_a.len());
                    assert_eq!(std::fs::read(&out).unwrap(), vtu_a);
                }
            })
        };
        let t_plain = {
            let study = study.clone();
            let vol_wb = vol_wb.clone();
            let e2e_cache_str = e2e_cache_str.clone();
            let race_hash = race_hash.clone();
            let e2e_barrier = e2e_barrier.clone();
            std::thread::spawn(move || {
                e2e_barrier.wait();
                for _ in 0..4usize {
                    let done = crate::solve_prepared(&prepared, &study, Some(&vol_wb), Some(&e2e_cache_str), true, false, None, None).unwrap();
                    assert_eq!(done.staleness.solve_hash, race_hash);
                }
            })
        };
        t_vol.join().unwrap();
        t_plain.join().unwrap();
        assert!(load_cached_volume_vtu(&race_hash, Some(&e2e_cache_str)).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// E1: renaming a component/body refreshes qualified face names across `summary.body_summaries`,
    /// `summary.stress_jump.max_jump_faces`, `summary.warnings`, `summary.fatigue.body_results`,
    /// `summary.thermal.boundary_heat_flows`, AND `surface_field.face_names`, with zero leftover
    /// old names, including name swaps, prefix shadowing, and multi-body CFD without `body_summaries`.
    #[test]
    fn cached_assembly_rename_refreshes_summary_and_surface_field_face_names() {
        let mut summary: WireResultSummary = serde_json::from_str(&summary_json("h")).unwrap();
        let body = |id: &str| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 4,
            element_count: 1,
            max_displacement_m: 1e-6,
            max_von_mises_pa: 6.6e6,
            min_safety_factor: Some(37.7),
            min_temperature_c: None,
            max_temperature_c: None,
        };
        summary.study_id = "pair".into();
        summary.body_summaries = vec![body("Block"), body("Block (Part:2)")];
        summary.stress_jump = Some(fx_fea_types::WireStressJumpStats {
            max_jump_pa: 2.1e6,
            max_jump_rel: 0.322,
            rms_jump_rel: 0.048,
            max_jump_pos_m: [0.036, 0.01, 0.0],
            max_jump_faces: vec!["Block (Part:2)::F3:+y".into(), "Block (Part:2)::F3:-z".into()],
            max_unaveraged_von_mises_pa: 6.7e6,
        });
        summary.warnings = vec![
            "Large element-to-element stress jump (32.2% of peak) near face 'Block (Part:2)::F3:+y', 'Block (Part:2)::F3:-z' — refine the mesh"
                .into(),
            "Clamp: bound to inferred face 'Block (Part:2)::F3:+x' (topology may shift after CAD edits)".into(),
            "Body `Block (Part:2)` has no CAD material with elastic data".into(),
        ];
        summary.fatigue = Some(fx_fea_types::WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
            min_life_cycles: 1e5,
            max_damage: 0.1,
            min_fatigue_sf: 2.0,
            design_cycles: 1e4,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(1.5),
            body_results: vec![
                fx_fea_types::WireFatigueBodySummary {
                    body_name: "Block".into(),
                    max_von_mises_pa: 5e6,
                    max_stress_amplitude_pa: 5e6,
                    min_cycles: 1e9,
                    max_damage: 0.0,
                    min_safety_factor: 40.0,
                    endurance_safety_factor: Some(40.0),
                    yield_pa: Some(250e6),
                    uts_pa: Some(500e6),
                },
                fx_fea_types::WireFatigueBodySummary {
                    body_name: "Block (Part:2)".into(),
                    max_von_mises_pa: 6.6e6,
                    max_stress_amplitude_pa: 6.6e6,
                    min_cycles: 1e5,
                    max_damage: 0.1,
                    min_safety_factor: 2.0,
                    endurance_safety_factor: Some(1.5),
                    yield_pa: Some(250e6),
                    uts_pa: Some(500e6),
                },
            ],
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        });
        summary.thermal = Some(fx_fea_types::WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 80.0,
            max_heat_flux_w_m2: 1e4,
            total_heat_in_w: 2.0,
            total_heat_out_w: 2.0,
            heat_balance_error_rel: 0.0,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: Some(0.0),
            heat_flow_negligible: false,
            boundary_heat_flows: vec![fx_fea_types::WireBoundaryHeatFlow { name: "Block (Part:2)::F3:+x".into(), net_heat_w: 2.0 }],
        });
        let mut sf = WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![2],
            face_names: vec!["Block::F3:-x".into(), "Block::F3:+x".into(), "Block (Part:2)::F3:+y".into(), "Block (Part:2)::F3:-z".into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        };

        let new_bodies = vec!["Block".to_owned(), "Block (Widget:2)".to_owned()];
        relabel_cached_result(&mut summary, Some(&mut sf), "pair", &new_bodies);

        assert_eq!(summary.body_summaries.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["Block", "Block (Widget:2)"]);
        assert_eq!(summary.stress_jump.as_ref().unwrap().max_jump_faces, ["Block (Widget:2)::F3:+y", "Block (Widget:2)::F3:-z"]);
        assert_eq!(sf.face_names, ["Block::F3:-x", "Block::F3:+x", "Block (Widget:2)::F3:+y", "Block (Widget:2)::F3:-z"]);
        assert_eq!(
            summary.fatigue.as_ref().unwrap().body_results.iter().map(|r| r.body_name.as_str()).collect::<Vec<_>>(),
            ["Block", "Block (Widget:2)"]
        );
        assert_eq!(summary.thermal.as_ref().unwrap().boundary_heat_flows[0].name, "Block (Widget:2)::F3:+x");
        let summary_text = serde_json::to_string(&summary).unwrap();
        assert!(!summary_text.contains("Part"), "zero leftover Part in cached summary: {summary_text}");
        assert!(sf.face_names.iter().all(|f| !f.contains("Part")), "zero leftover Part in surface_field: {:?}", sf.face_names);

        // Prefix shadowing and name swapping stay disjoint in a single pass.
        let mut prefix_sf = WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            face_names: vec!["A::F1".into(), "A::B::F1".into(), "Fluid Slice".into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        };
        relabel_cached_surface_field(&mut prefix_sf, &["A".into(), "A::B".into()], &["X".into(), "A::B".into()]);
        assert_eq!(prefix_sf.face_names, ["X::F1", "A::B::F1", "Fluid Slice"]);

        let mut swap_sf = prefix_sf.clone();
        swap_sf.face_names = vec!["Part::F1".into(), "Widget::F2".into()];
        relabel_cached_surface_field(&mut swap_sf, &["Part".into(), "Widget".into()], &["Widget".into(), "Part".into()]);
        assert_eq!(swap_sf.face_names, ["Widget::F1", "Part::F2"]);

        // Multi-body CFD (empty `body_summaries`) infers body order from `surface_field.face_names`
        // and keeps synthetic non-qualified faces like `Fluid Slice` untouched.
        let mut cfd_summary: WireResultSummary = serde_json::from_str(&summary_json("h")).unwrap();
        cfd_summary.body_summaries.clear();
        cfd_summary.warnings = vec!["inlet face 'Part::F1' clipped".into()];
        let mut cfd_sf = WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![0],
            face_names: vec!["Block::F1".into(), "Part::F1".into(), "Fluid Slice".into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        };
        relabel_cached_result(&mut cfd_summary, Some(&mut cfd_sf), "cfd", &["Block".into(), "Widget".into()]);
        assert_eq!(cfd_sf.face_names, ["Block::F1", "Widget::F1", "Fluid Slice"]);
        assert_eq!(cfd_summary.warnings[0], "inlet face 'Widget::F1' clipped");
    }

    /// E1 end-to-end cache hit: after solving with `Block (Part:2)`, a cache hit with
    /// `Block (Widget:2)` returns updated `summary` AND `surface_field.face_names` without
    /// re-running the worker.
    #[cfg(unix)]
    #[test]
    fn execute_job_cache_hit_refreshes_surface_field_and_stress_jump_after_rename() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let root = temp_root("e1-cache-rename-hit");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let hash = hash_name(51);

        let sf_part = WireSurfaceField {
            positions_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            tri_indices: vec![[0, 1, 2]],
            tri_face: vec![1],
            face_names: vec!["Block::F3:-x".into(), "Block (Part:2)::F3:+y".into()],
            element_edges: Vec::new(),
            frames: Vec::new(),
        };
        let sf_bytes = sf_part.to_bytes().unwrap();

        let mut summary: WireResultSummary = serde_json::from_str(&summary_json(&hash)).unwrap();
        summary.study_id = "pair".into();
        summary.body_summaries = vec![
            fx_fea_types::WireBodySummary {
                id: "Block".into(),
                node_count: 4,
                element_count: 1,
                max_displacement_m: 1e-6,
                max_von_mises_pa: 5e6,
                min_safety_factor: Some(50.0),
                min_temperature_c: None,
                max_temperature_c: None,
            },
            fx_fea_types::WireBodySummary {
                id: "Block (Part:2)".into(),
                node_count: 4,
                element_count: 1,
                max_displacement_m: 1e-6,
                max_von_mises_pa: 6.6e6,
                min_safety_factor: Some(37.7),
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        summary.stress_jump = Some(fx_fea_types::WireStressJumpStats {
            max_jump_pa: 2e6,
            max_jump_rel: 0.32,
            rms_jump_rel: 0.04,
            max_jump_pos_m: [0.0; 3],
            max_jump_faces: vec!["Block (Part:2)::F3:+y".into()],
            max_unaveraged_von_mises_pa: 6.7e6,
        });
        summary.warnings = vec!["Large element-to-element stress jump (32.0% of peak) near face 'Block (Part:2)::F3:+y'".into()];
        let summary_text = serde_json::to_string(&summary).unwrap();
        write_entry(&cache, &hash, &summary_text, Some(&sf_bytes), None);

        let mut job = any_job();
        job.study_id = "pair".into();
        job.job_id = hash.clone();
        job.bodies = vec![
            WireBody { id: "Block".into(), geometry: job.geometry.clone(), material: job.material.clone(), mesh: None, shell: None },
            WireBody { id: "Block (Widget:2)".into(), geometry: job.geometry.clone(), material: job.material.clone(), mesh: None, shell: None },
        ];

        // Notice no worker binary is needed because the cache hits.
        let (hit_summary, hit_sf, cached) = execute_job(&job, &hash, Some("/nonexistent-worker"), Some(&cache_str), false, None, None).unwrap();
        assert!(cached);
        let hit_sf = hit_sf.expect("cached surface field");
        assert_eq!(hit_summary.body_summaries[1].id, "Block (Widget:2)");
        assert_eq!(hit_summary.stress_jump.as_ref().unwrap().max_jump_faces, ["Block (Widget:2)::F3:+y"]);
        assert_eq!(hit_summary.warnings[0], "Large element-to-element stress jump (32.0% of peak) near face 'Block (Widget:2)::F3:+y'");
        assert_eq!(hit_sf.face_names, ["Block::F3:-x", "Block (Widget:2)::F3:+y"]);
        assert!(hit_sf.face_names.iter().all(|n| !n.contains("Part")));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// F1: `required_capabilities` maps each v4 solver feature to its exact capability token, and
    /// `check_worker_capabilities` rejects both protocol-3 workers and protocol-4 workers missing
    /// a required capability before dispatching.
    #[test]
    fn required_capabilities_and_capability_checks_cover_all_v4_features() {
        let base = any_job();
        assert!(required_capabilities(&base).is_empty(), "plain static job requires no v4-only capability");

        // Body-qualified CFD ports.
        let mut cfd_ports = base.clone();
        let mut cfd = WireAnalysisType::cfd_default();
        if let WireAnalysisType::CfdFlow { mode, inlet_face_refs, .. } = &mut cfd {
            *mode = fx_fea_types::WireFlowMode::Internal;
            inlet_face_refs.push(fx_fea_types::WireFaceRef { body: 1, face: "F1:-x".into() });
        }
        cfd_ports.analysis = cfd;
        assert_eq!(required_capabilities(&cfd_ports), [CAP_CFD_BODY_PORTS]);

        // Drop test: default zero velocity needs no capability; ReplaceDropHeight or non-zero velocity does.
        let mut drop_default = base.clone();
        drop_default.analysis = WireAnalysisType::drop_test_default();
        assert!(required_capabilities(&drop_default).is_empty());

        let mut drop_replace = drop_default.clone();
        if let WireAnalysisType::DropTest { velocity_mode, .. } = &mut drop_replace.analysis {
            *velocity_mode = Some(WireDropVelocityMode::ReplaceDropHeight);
        }
        assert_eq!(required_capabilities(&drop_replace), [CAP_DROP_VELOCITY_MODE]);

        let mut drop_vel = drop_default;
        if let WireAnalysisType::DropTest { initial_velocity_m_s, .. } = &mut drop_vel.analysis {
            *initial_velocity_m_s = [0.0, 0.0, -0.5];
        }
        assert_eq!(required_capabilities(&drop_vel), [CAP_DROP_VELOCITY_MODE]);

        // Fatigue single-body vs multi-body.
        let mut fat = base.clone();
        fat.fatigue = Some(fx_fea_types::WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: 500e6,
            endurance_pa: 200e6,
            endurance_cycles: 1e6,
            design_cycles: 1e5,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
            constant: None,
            surface: None,
        });
        assert_eq!(required_capabilities(&fat), [CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_SIGNED_STRESS]);
        let mut topper = fat.clone();
        topper.fatigue.as_mut().unwrap().mean_stress = WireMeanStressCorrection::SmithWatsonTopper;
        assert_eq!(required_capabilities(&topper), [CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_MEASURED_CURVE, CAP_FATIGUE_SIGNED_STRESS]);
        // That none stays constant is a field an older worker refuses too.
        for constant in [fx_fea_types::WireFatigueConstant::default(), fx_fea_types::WireFatigueConstant { temperature: true, ..Default::default() }]
        {
            let mut stays = fat.clone();
            stays.fatigue.as_mut().unwrap().constant = Some(constant);
            assert_eq!(required_capabilities(&stays), [CAP_FATIGUE_CONSTANT_LOADS, CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_SIGNED_STRESS]);
        }
        let mut extras = fat.clone();
        if let Some(f) = extras.fatigue.as_mut() {
            f.scatter = Some(fx_fea_types::WireFatigueScatter { log_life_sd: 0.2, survival_percent: 97.7, tests: None });
            f.notch_material = Some(fx_fea_types::WireNotchMaterial::Steel);
        }
        assert_eq!(
            required_capabilities(&extras),
            [CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_NOTCH_SUPPORT, CAP_FATIGUE_SCATTER, CAP_FATIGUE_SIGNED_STRESS]
        );
        fat.bodies = vec![
            WireBody { id: "A".into(), geometry: base.geometry.clone(), material: base.material.clone(), mesh: None, shell: None },
            WireBody { id: "B".into(), geometry: base.geometry.clone(), material: base.material.clone(), mesh: None, shell: None },
        ];
        assert_eq!(required_capabilities(&fat), [CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_PER_BODY, CAP_FATIGUE_SIGNED_STRESS]);
        // Steel studies still run on a worker that calls every life below S_e infinite; aluminium ones do not.
        fat.bodies[1].material.young_pa = 68.9e9;
        assert_eq!(
            required_capabilities(&fat),
            [CAP_FATIGUE_DESIGN_LIFE_SF, CAP_FATIGUE_PER_BODY, CAP_FATIGUE_SIGNED_STRESS, CAP_FATIGUE_STRENGTH_CYCLES]
        );
        topper.material.young_pa = 68.9e9;
        assert!(required_capabilities(&topper).contains(&CAP_FATIGUE_STRENGTH_CYCLES));

        // Offset shell (single-body and multi-body) vs centered shell.
        let mut shell_centered = base.clone();
        shell_centered.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.001, offset: 0.0 });
        assert!(required_capabilities(&shell_centered).is_empty());
        let mut shell_offset = shell_centered;
        shell_offset.shell.as_mut().unwrap().offset = 0.5;
        assert_eq!(required_capabilities(&shell_offset), [CAP_SHELL_OFFSET_END_LOAD]);

        // Thermal and volume export.
        let mut thermal = base.clone();
        thermal.analysis = WireAnalysisType::Thermal;
        thermal.export_volume_vtu = true;
        assert_eq!(required_capabilities(&thermal), [CAP_THERMAL_BOUNDARY_HEAT, CAP_VOLUME_ALIGNED_FIELDS]);

        // Protocol-3 worker declaration is rejected even on a plain static job.
        let proto3 = WireWorkerInfo {
            protocol_version: 3,
            worker_version: "0.1.0".into(),
            worker_git_rev: "47ed7b89".into(),
            fieldcraft_rev: "cd61ee70".into(),
            capabilities: Vec::new(),
        };
        let err = check_worker_capabilities(&proto3, &base).expect_err("protocol 3 must be rejected");
        assert_eq!(err.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::ProtocolMismatch));
        assert!(err.message.contains("protocol_version 3") && err.message.contains("expected 4"), "{err}");

        // Protocol-4 worker missing `cfd_body_ports` is accepted for plain static, rejected for body-port CFD.
        let partial_v4 = WireWorkerInfo {
            protocol_version: PROTOCOL_VERSION,
            worker_version: "0.2.0".into(),
            worker_git_rev: "partial4".into(),
            fieldcraft_rev: "cd61ee70".into(),
            capabilities: WORKER_CAPABILITIES.iter().copied().filter(|&c| c != CAP_CFD_BODY_PORTS).map(str::to_owned).collect(),
        };
        assert!(check_worker_capabilities(&partial_v4, &base).is_ok());
        let err = check_worker_capabilities(&partial_v4, &cfd_ports).expect_err("missing cfd_body_ports must be rejected");
        assert_eq!(err.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::ProtocolMismatch));
        assert!(err.message.contains(CAP_CFD_BODY_PORTS), "{err}");
    }

    /// F1 end-to-end pre-dispatch checks: both a mocked protocol-3 worker AND a mocked protocol-4
    /// worker missing `cfd_body_ports` are refused BEFORE `fea-worker run` is ever spawned, and
    /// `probe_runtime` surfaces capability gaps cleanly.
    #[cfg(unix)]
    #[test]
    fn incompatible_protocol_3_and_missing_capability_workers_are_refused_before_dispatch() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let root = temp_root("f1-pre-dispatch-caps");
        let cache_str = root.join("cache").to_string_lossy().into_owned();
        let counter_p3 = root.join("runs-p3.log");
        let counter_p4 = root.join("runs-p4.log");

        // 1. Mocked protocol-3 worker declaration (pre-v4, no capabilities field).
        let p3_reply = r#"{"protocol_version":3,"worker_version":"0.1.0","worker_git_rev":"47ed7b89","fieldcraft_rev":"cd61ee70"}"#;
        let worker_p3 = fake_worker(
            "f1-proto3",
            &format!(
                "if [ \"$1\" = \"version\" ]; then echo '{p3_reply}'; exit 0; fi\n\
echo run >> '{}'\nexit 1",
                counter_p3.display()
            ),
        );
        let wb_p3 = worker_p3.to_string_lossy().into_owned();
        let probe_p3 = probe_runtime(Some(&wb_p3));
        assert!(!probe_p3.worker_available);
        assert!(probe_p3.worker_info.is_none());
        assert!(probe_p3.worker_error.as_deref().is_some_and(|e| e.contains("protocol_version 3")), "{probe_p3:?}");
        let reason_p3 = probe_p3.unavailable_reason().expect("protocol-3 worker must report why it is unavailable");
        assert_eq!(Some(reason_p3.as_str()), probe_p3.worker_error.as_deref(), "{probe_p3:?}");

        let hash = hash_name(61);
        let mut cfd_job = any_job();
        cfd_job.job_id = hash.clone();
        let mut cfd = WireAnalysisType::cfd_default();
        if let WireAnalysisType::CfdFlow { mode, inlet_face_refs, .. } = &mut cfd {
            *mode = fx_fea_types::WireFlowMode::Internal;
            inlet_face_refs.push(fx_fea_types::WireFaceRef { body: 1, face: "F1:-x".into() });
        }
        cfd_job.analysis = cfd;

        let err_p3 = execute_job(&cfd_job, &hash, Some(&wb_p3), Some(&cache_str), true, None, None)
            .expect_err("protocol-3 worker must be refused before spawning run");
        assert_eq!(err_p3.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::ProtocolMismatch));
        assert!(err_p3.message.contains("protocol_version 3"), "{err_p3}");
        assert_eq!(run_count(&counter_p3), 0, "protocol-3 worker must never be invoked");

        // 2. Mocked protocol-4 worker advertising all capabilities EXCEPT `cfd_body_ports`.
        let caps_without_cfd: Vec<&str> = WORKER_CAPABILITIES.iter().copied().filter(|&c| c != CAP_CFD_BODY_PORTS).collect();
        let p4_reply = worker_version_json(PROTOCOL_VERSION, &caps_without_cfd);
        let worker_p4 = fake_worker(
            "f1-proto4-no-cfd-ports",
            &format!(
                "if [ \"$1\" = \"version\" ]; then echo '{p4_reply}'; exit 0; fi\n\
echo run >> '{}'\nexit 1",
                counter_p4.display()
            ),
        );
        let wb_p4 = worker_p4.to_string_lossy().into_owned();
        let probe_p4 = probe_runtime(Some(&wb_p4));
        assert!(probe_p4.worker_available);
        assert!(probe_p4.worker_error.is_none());
        assert!(!probe_p4.capabilities.iter().any(|c| c == CAP_CFD_BODY_PORTS));
        assert_eq!(probe_p4.missing_capabilities, [CAP_CFD_BODY_PORTS]);
        let reason_p4 = probe_p4.unavailable_reason().expect("missing-capability worker must report the gap");
        assert!(reason_p4.contains("missing required solver capability: cfd_body_ports"), "{reason_p4}");

        let err_p4 = execute_job(&cfd_job, &hash, Some(&wb_p4), Some(&cache_str), true, None, None)
            .expect_err("protocol-4 worker missing cfd_body_ports must be refused before dispatch");
        assert_eq!(err_p4.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::ProtocolMismatch));
        assert!(err_p4.message.contains(CAP_CFD_BODY_PORTS), "{err_p4}");
        assert!(err_p4.to_string().contains("Update fea-worker"), "{err_p4}");
        assert_eq!(run_count(&counter_p4), 0, "incompatible protocol-4 worker must never be invoked");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// E2: `CancelHandle` atomically arbitrates `Running -> Cancelling` vs `Running -> Committing`.
    #[test]
    fn cancel_handle_commit_gate_is_mutually_exclusive() {
        let before_commit = CancelHandle::new();
        assert_eq!(before_commit.phase(), CancelPhase::Running);
        assert!(before_commit.try_cancel());
        assert!(!before_commit.try_cancel(), "second cancel returns false");
        assert_eq!(before_commit.phase(), CancelPhase::Cancelling);
        assert!(before_commit.is_cancelled());
        assert!(before_commit.try_begin_commit().is_none(), "commit refused once cancelling");

        let after_commit = CancelHandle::new();
        let _guard = after_commit.try_begin_commit().expect("commit enters from Running");
        assert_eq!(after_commit.phase(), CancelPhase::Committing);
        assert!(!after_commit.try_cancel(), "cancel too late once committing");
        assert!(!after_commit.is_cancelled());
        assert!(after_commit.try_begin_commit().is_some(), "re-entering commit is idempotent");
    }

    /// E2: tampering with `summary.json` (invented stress/safety factor or clearing
    /// `surface_field_file`) or encountering a legacy unchecked cache (`fields.meta.json` without
    /// `commit.meta.json`) triggers a fresh solve, restores authentic numbers, and commits the
    /// verified record while cleaning up legacy metadata files.
    #[cfg(unix)]
    #[test]
    fn e2_corrupted_summary_and_legacy_cache_trigger_fresh_solve_and_upgrade_commit_record() {
        let _budget = crate::jobs::test_exclusive_slot_budget();
        let (doc_json, study) = simple_box_doc_and_study();
        let root = temp_root("e2-summary-integrity");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let counter = root.join("runs.log");
        let sf_bytes = surface_field_bytes();
        std::fs::write(&sf_src, &sf_bytes).unwrap();

        let worker = counting_fake_worker("e2-integrity-worker", "e2", &counter, &sf_src, None, false);
        let wb = worker.to_string_lossy().into_owned();
        let tol = crate::default_exchange_tolerance();

        // 1. Cold solve writes `summary.json`, `surface_field.bin`, and final `commit.meta.json`.
        let r1 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(!r1.cached);
        assert_eq!(run_count(&counter), 1);
        let entry = cache.join("results").join(&r1.staleness.solve_hash);
        assert!(entry.join(native::COMMIT_META_NAME).is_file());
        assert!(!entry.join(native::LEGACY_FIELDS_META_NAME).exists());

        // Warm solve hits cache without invoking worker.
        let r2 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(r2.cached);
        assert_eq!(run_count(&counter), 1);

        // 2. Corrupt `summary.json` with an invented safety factor and stress.
        let summary_path = entry.join(native::SUMMARY_NAME);
        let mut forged: serde_json::Value = serde_json::from_slice(&std::fs::read(&summary_path).unwrap()).unwrap();
        forged["max_von_mises_pa"] = serde_json::json!(1.0);
        forged["min_safety_factor"] = serde_json::json!(999.0);
        std::fs::write(&summary_path, serde_json::to_vec_pretty(&forged).unwrap()).unwrap();
        assert!(matches!(crate::check_study_status(&doc_json, &study, tol, Some(&wb), Some(&cache_str)), CheckOutcome::Stale { .. }));
        let r3 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(!r3.cached, "tampered summary must trigger a fresh solve");
        assert_eq!(run_count(&counter), 2);
        assert_eq!(r3.summary.min_safety_factor, r1.summary.min_safety_factor);
        assert_eq!(r3.summary.max_von_mises_pa, r1.summary.max_von_mises_pa);

        // 3. Clearing `surface_field_file` in `summary.json` must also miss and rebuild cleanly.
        let mut null_sf: serde_json::Value = serde_json::from_slice(&std::fs::read(&summary_path).unwrap()).unwrap();
        null_sf["surface_field_file"] = serde_json::Value::Null;
        std::fs::write(&summary_path, serde_json::to_vec_pretty(&null_sf).unwrap()).unwrap();
        let r4 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(!r4.cached, "clearing surface_field_file must trigger a fresh solve");
        assert_eq!(run_count(&counter), 3);
        assert!(r4.surface_field.is_some());

        // 4. Legacy pre-E2 cache entry (`fields.meta.json`, no `commit.meta.json`) is rejected
        // gracefully, re-solved once, and upgraded to `commit.meta.json`.
        std::fs::remove_file(entry.join(native::COMMIT_META_NAME)).unwrap();
        let legacy_fields = serde_json::json!({
            "protocol_version": fx_fea_types::PROTOCOL_VERSION,
            "job_id": r1.staleness.solve_hash,
            "surface_field": native::CachedFileRecord::of(&sf_bytes),
        });
        std::fs::write(entry.join(native::LEGACY_FIELDS_META_NAME), serde_json::to_vec_pretty(&legacy_fields).unwrap()).unwrap();
        assert!(matches!(crate::check_study_status(&doc_json, &study, tol, Some(&wb), Some(&cache_str)), CheckOutcome::Stale { .. }));
        let r5 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(!r5.cached, "legacy unchecked cache entry must trigger a fresh solve");
        assert_eq!(run_count(&counter), 4);
        assert!(entry.join(native::COMMIT_META_NAME).is_file());
        assert!(!entry.join(native::LEGACY_FIELDS_META_NAME).exists(), "upgrade removes legacy metadata");

        // Follow-up solve hits the upgraded cache cleanly.
        let r6 = crate::run_study_pipeline(&doc_json, &study, tol, Some(&wb), Some(&cache_str), false, None, None).unwrap();
        assert!(r6.cached);
        assert_eq!(run_count(&counter), 4);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// G1: `execute_job_for_fingerprint` acquires a synchronous slot ONLY after a verified cache
    /// miss (or `bypass_cache: true`), so verified cache hits succeed even when all 4 slots are
    /// busy, evicted/uncommitted entries and bypasses are refused without invoking the worker,
    /// and a background job inherits its slot without self-refusing at full 4-slot saturation.
    #[cfg(unix)]
    #[test]
    fn g1_execute_job_acquires_slot_after_cache_miss_and_preserves_cache_hits_and_async_nesting() {
        let _exclusive = crate::jobs::test_exclusive_slot_budget();
        let root = temp_root("g1-worker-slot");
        let cache = root.join("cache");
        let cache_str = cache.to_string_lossy().into_owned();
        let sf_src = root.join("surface_field.bin");
        let counter = root.join("runs.log");
        std::fs::write(&sf_src, surface_field_bytes()).unwrap();

        let worker = counting_fake_worker("g1-worker-slot", "g1-slot", &counter, &sf_src, None, false);
        let wb = worker.to_string_lossy().into_owned();
        let direct_hash = hash_name(91);
        let mut job = any_job();
        job.job_id = direct_hash.clone();

        // Cold run populates a verified cache entry and releases its sync slot immediately.
        let cold = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), false, None, None)
            .expect("cold solve succeeds");
        assert!(!cold.cached);
        assert_eq!(run_count(&counter), 1);
        assert_eq!(crate::jobs::active_slots(), 0);

        // Fill all MAX_RUNNING (4) global slots with real background jobs.
        let entered = Arc::new(std::sync::Barrier::new(crate::jobs::MAX_RUNNING + 1));
        let mut gates = Vec::new();
        for _ in 0..crate::jobs::MAX_RUNNING {
            let entered = Arc::clone(&entered);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let _ = crate::jobs::start("sim.solve", "g1-busy", move |_, _| {
                entered.wait();
                let _ = rx.recv();
                Ok(crate::jobs::JobDone { reply: serde_json::json!({}), completed: None })
            })
            .expect("start busy job");
            gates.push(tx);
        }
        entered.wait();
        assert_eq!(crate::jobs::active_slots(), crate::jobs::MAX_RUNNING);

        // 1. Verified cache hit serves cleanly without consuming a slot or invoking the worker.
        let hit = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), false, None, None)
            .expect("verified cache hit must succeed even when all 4 slots are busy");
        assert!(hit.cached);
        assert_eq!(run_count(&counter), 1);

        // 2. bypass_cache skips the cache and is refused before launching the worker.
        let bypass_err = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), true, None, None)
            .err()
            .expect("bypass_cache must be refused when all 4 slots are busy");
        assert!(bypass_err.to_string().contains("already running"), "{bypass_err}");
        assert_eq!(run_count(&counter), 1);

        // 3. Evicted cache entry misses and is refused right after the miss (no eviction race).
        let entry_dir = cache.join("results").join(&direct_hash);
        std::fs::remove_dir_all(&entry_dir).unwrap();
        let miss_err = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), false, None, None)
            .err()
            .expect("evicted cache entry must miss and be refused when all 4 slots are busy");
        assert!(miss_err.to_string().contains("already running"), "{miss_err}");
        assert_eq!(run_count(&counter), 1);

        // 4. Uncommitted/invalid cache entry also misses and is refused without running the worker.
        std::fs::create_dir_all(&entry_dir).unwrap();
        std::fs::write(entry_dir.join(native::SUMMARY_NAME), summary_json(&direct_hash)).unwrap();
        let invalid_err = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), false, None, None)
            .err()
            .expect("uncommitted cache entry must miss and be refused when all 4 slots are busy");
        assert!(invalid_err.to_string().contains("already running"), "{invalid_err}");
        assert_eq!(run_count(&counter), 1);

        // 5. Release one background job (3 remain busy) and run a 4th background job that calls
        // `execute_job_for_fingerprint` with `bypass_cache: true`: it inherits its own slot at
        // full 4-slot saturation instead of demanding a 5th slot.
        drop(gates.pop());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while crate::jobs::active_slots() >= crate::jobs::MAX_RUNNING && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(crate::jobs::active_slots(), crate::jobs::MAX_RUNNING - 1);

        let nested_id = {
            let job = job.clone();
            let direct_hash = direct_hash.clone();
            let wb = wb.clone();
            let cache_str = cache_str.clone();
            crate::jobs::start("sim.solve", "g1-nested", move |cancel, progress| {
                let executed =
                    execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), true, Some(cancel), Some(progress))
                        .map_err(|e| e.to_string())?;
                Ok(crate::jobs::JobDone { reply: serde_json::json!({"cached": executed.cached}), completed: None })
            })
            .expect("4th background job fits in the freed slot")
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let nested_snap = loop {
            let snap = crate::jobs::snapshot(Some(&nested_id)).expect("nested job known");
            if snap.state != crate::schema::SimJobState::Running || std::time::Instant::now() > deadline {
                break snap;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(nested_snap.state, crate::schema::SimJobState::Done, "error: {:?}", nested_snap.error);
        assert_eq!(run_count(&counter), 2);

        // 6. Release remaining busy jobs; synchronous bypass_cache solve succeeds again and frees its slot.
        gates.clear();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while crate::jobs::active_slots() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(crate::jobs::active_slots(), 0);
        let after = execute_job_for_fingerprint(&job, &direct_hash, None, false, Some(&wb), Some(&cache_str), true, None, None)
            .expect("sync solve succeeds once slots are free");
        assert!(!after.cached);
        assert_eq!(run_count(&counter), 3);
        assert_eq!(crate::jobs::active_slots(), 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}
