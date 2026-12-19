//! One publication rule for window and command exports, with synchronized cancellation/commit
//! gating (E2) and single-frame disk streaming for animation series (G1).

#[cfg(not(target_arch = "wasm32"))]
use std::io::Write as _;
use std::path::{Path, PathBuf};

use solidcraft_engine::io::{safe_write, vfs};

use crate::export_vtu::{default_export_path, sanitize_file_stem};
use crate::worker::{CancelHandle, CommitGuard};

/// Error message returned when an export is stopped by a [`CancelHandle`] before commit begins
/// (matches [`crate::worker::SolveFailure::cancelled`]).
pub const EXPORT_CANCELLED: &str = "simulation cancelled";

/// Chunk size for buffered cancellation checks while writing byte payloads or streaming frames.
#[cfg(not(target_arch = "wasm32"))]
const CANCEL_CHECK_INTERVAL: usize = 64 * 1024;

#[cfg(not(target_arch = "wasm32"))]
static STAGE_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(not(target_arch = "wasm32"))]
static SERIES_REPLACE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check_cancelled(cancel: Option<&CancelHandle>) -> Result<(), String> {
    if cancel.is_some_and(CancelHandle::is_cancelled) { Err(EXPORT_CANCELLED.to_owned()) } else { Ok(()) }
}

fn acquire_commit(cancel: Option<&CancelHandle>) -> Result<Option<CommitGuard>, String> {
    match cancel {
        Some(c) => match c.try_begin_commit() {
            Some(guard) => Ok(Some(guard)),
            None => Err(EXPORT_CANCELLED.to_owned()),
        },
        None => Ok(None),
    }
}

/// Ensure `path`'s parent directory exists on native targets (browser VFS keys files directly).
fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        vfs::check_not_read_only(&path.to_string_lossy()).map_err(|e| format!("write `{}`: {e}", path.display()))?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("create folder `{}`: {e}", parent.display()))?;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = path;
    Ok(())
}

/// Fast pre-check before exclusive creation: avoids unnecessary work when a candidate name is
/// already taken. Exclusivity is still enforced atomically by the kernel (`hard_link` / `O_EXCL`).
fn candidate_exists(path: &Path) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::symlink_metadata(path).is_ok()
    }
    #[cfg(target_arch = "wasm32")]
    {
        vfs::exists(&path.to_string_lossy())
    }
}

/// Whether `path` names an existing folder (the browser build has no folders).
fn is_folder(path: &Path) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        path.is_dir()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        false
    }
}

/// Remove a file this export created, best effort (a failed or cancelled export leaves nothing behind).
#[cfg(not(target_arch = "wasm32"))]
fn discard(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// The folder a file sits in: `.` for a bare file name.
fn folder_of(path: &Path) -> PathBuf {
    path.parent().filter(|p| !p.as_os_str().is_empty()).map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Flush a staged file to disk, ignoring only filesystem-level `fsync` refusals (e.g., FUSE/SMB
/// mounts that lack `fsync`), while still surfacing real I/O failures such as `ENOSPC` or `EIO`.
#[cfg(not(target_arch = "wasm32"))]
fn sync_file(file: &std::fs::File) -> std::io::Result<()> {
    match file.sync_all() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported || (cfg!(unix) && matches!(e.raw_os_error(), Some(22 | 25 | 45 | 95))) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Flush the parent directory entry after an atomic rename on Unix (best effort).
#[cfg(not(target_arch = "wasm32"))]
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && let Ok(d) = std::fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A hidden name beside `path` for a staged (`stage`) or set-aside (`prev`) copy, unique to this
/// call so concurrent exports never share one.
#[cfg(not(target_arch = "wasm32"))]
fn side_name(path: &Path, role: &str, call: u64) -> PathBuf {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.{role}-{}-{call}", std::process::id()))
}

/// Streaming writer that tracks exact bytes written and polls `cancel` every
/// [`CANCEL_CHECK_INTERVAL`] bytes so cancelling stops a large frame write promptly.
///
/// A cancelled write fails with [`std::io::ErrorKind::Other`], never `Interrupted`: `write_all`
/// (and so `write!`) retries `Interrupted` forever, which would spin a cancelled export at full CPU.
#[cfg(not(target_arch = "wasm32"))]
struct CancelCountingWriter<'a, W: std::io::Write> {
    inner: W,
    cancel: Option<&'a CancelHandle>,
    bytes: usize,
    since_check: usize,
    cancelled: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a, W: std::io::Write> CancelCountingWriter<'a, W> {
    fn new(inner: W, cancel: Option<&'a CancelHandle>) -> Self {
        Self { inner, cancel, bytes: 0, since_check: 0, cancelled: false }
    }

    fn was_cancelled(&self) -> bool {
        self.cancelled
    }

    fn into_parts(self) -> (W, usize) {
        (self.inner, self.bytes)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<W: std::io::Write> std::io::Write for CancelCountingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.since_check == 0 || self.since_check >= CANCEL_CHECK_INTERVAL {
            self.since_check = 0;
            if self.cancel.is_some_and(CancelHandle::is_cancelled) {
                self.cancelled = true;
                return Err(std::io::Error::other(EXPORT_CANCELLED));
            }
        }
        let n = self.inner.write(buf)?;
        self.bytes = self.bytes.saturating_add(n);
        self.since_check = self.since_check.saturating_add(n);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.cancel.is_some_and(CancelHandle::is_cancelled) {
            self.cancelled = true;
            return Err(std::io::Error::other(EXPORT_CANCELLED));
        }
        self.inner.flush()
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct TempCleanup<'a> {
    path: &'a Path,
    active: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempCleanup<'_> {
    fn drop(&mut self) {
        if self.active {
            discard(self.path);
        }
    }
}

/// One staged temporary file held by [`StagedFileBatch`]: only its paths and byte length live in
/// memory (never the expanded file contents).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
pub struct StagedFile {
    pub staged_path: PathBuf,
    pub final_path: PathBuf,
    pub byte_len: usize,
}

/// A batch of staged temporary files written one at a time directly to disk (`BufWriter<File>`),
/// keeping only staged paths, target paths, and byte lengths in memory (G1) and rolling back all
/// staged files automatically on drop if an error or cancellation aborts before commit (E2).
#[cfg(not(target_arch = "wasm32"))]
pub struct StagedFileBatch {
    call: u64,
    files: Vec<StagedFile>,
    committed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for StagedFileBatch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl StagedFileBatch {
    #[must_use]
    pub fn new() -> Self {
        let call = STAGE_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { call, files: Vec::new(), committed: false }
    }

    /// Files currently staged in this batch (metadata only: paths and byte lengths).
    #[must_use]
    pub fn files(&self) -> &[StagedFile] {
        &self.files
    }

    /// Total bytes across all files staged so far.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.files.iter().map(|f| f.byte_len).sum()
    }

    /// Stream one file directly into a hidden staged file beside `final_path`, checking `cancel`
    /// before, during, and after writing, and verifying the written byte length on disk.
    ///
    /// # Errors
    /// Cancelled before completion, or writing / syncing / verifying the staged file failed.
    pub fn stage_with(
        &mut self,
        final_path: PathBuf,
        cancel: Option<&CancelHandle>,
        write: impl FnOnce(&mut dyn std::io::Write) -> Result<(), String>,
    ) -> Result<usize, String> {
        check_cancelled(cancel)?;
        let staged_path = side_name(&final_path, "stage", self.call);
        let mut guard = TempCleanup { path: &staged_path, active: true };
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged_path)
            .map_err(|e| format!("write `{}`: {e}", final_path.display()))?;
        let buffered = std::io::BufWriter::with_capacity(CANCEL_CHECK_INTERVAL, file);
        let mut writer = CancelCountingWriter::new(buffered, cancel);
        if let Err(err) = write(&mut writer) {
            if writer.was_cancelled() || cancel.is_some_and(CancelHandle::is_cancelled) || err == EXPORT_CANCELLED {
                return Err(EXPORT_CANCELLED.to_owned());
            }
            return Err(format!("write `{}`: {err}", final_path.display()));
        }
        if let Err(e) = writer.flush() {
            if writer.was_cancelled() || cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(EXPORT_CANCELLED.to_owned());
            }
            return Err(format!("write `{}`: {e}", final_path.display()));
        }
        let (buffered, byte_len) = writer.into_parts();
        let file = buffered.into_inner().map_err(|e| format!("write `{}`: {}", final_path.display(), e.error()))?;
        sync_file(&file).map_err(|e| format!("write `{}`: {e}", final_path.display()))?;
        drop(file);
        check_cancelled(cancel)?;
        let on_disk = std::fs::metadata(&staged_path).map_err(|e| format!("write `{}`: {e}", final_path.display()))?.len();
        if on_disk != byte_len as u64 {
            return Err(format!("write `{}`: only {on_disk} of {byte_len} bytes were written", final_path.display()));
        }
        guard.active = false;
        drop(guard);
        self.files.push(StagedFile { staged_path, final_path, byte_len });
        Ok(byte_len)
    }

    /// Stage an in-memory byte slice in chunks with cancellation checks.
    ///
    /// # Errors
    /// Cancelled before completion, or writing the staged file failed.
    pub fn stage_bytes(&mut self, final_path: PathBuf, bytes: &[u8], cancel: Option<&CancelHandle>) -> Result<usize, String> {
        self.stage_with(final_path, cancel, |w| write_chunks_cancel(w, bytes, cancel))
    }

    /// Atomically replace a single staged explicit target after acquiring the commit gate.
    fn commit_single_replace(mut self, cancel: Option<&CancelHandle>) -> Result<usize, String> {
        let Some(entry) = self.files.first() else {
            self.committed = true;
            return Ok(0);
        };
        let _commit = acquire_commit(cancel)?;
        std::fs::rename(&entry.staged_path, &entry.final_path).map_err(|e| format!("write `{}`: {e}", entry.final_path.display()))?;
        sync_parent_dir(&entry.final_path);
        let bytes = entry.byte_len;
        self.committed = true;
        Ok(bytes)
    }

    /// Atomically replace a staged series (frames first, collection last) with rollback on error
    /// and synchronized commit gating against `cancel`.
    fn commit_series_replace(mut self, cancel: Option<&CancelHandle>) -> Result<usize, String> {
        self.commit_series_replace_with(cancel, &mut |from, to| std::fs::rename(from, to), None)
    }

    fn commit_series_replace_with(
        &mut self,
        cancel: Option<&CancelHandle>,
        rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
        on_commit_entered: Option<&mut dyn FnMut()>,
    ) -> Result<usize, String> {
        let _turn = SERIES_REPLACE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _commit = acquire_commit(cancel)?;
        if let Some(hook) = on_commit_entered {
            hook();
        }
        let Some(last) = self.files.last() else {
            self.committed = true;
            return Ok(0);
        };
        let collection = last.final_path.as_path();

        let mut placed: Vec<&Path> = Vec::with_capacity(self.files.len());
        let mut set_aside: Vec<(PathBuf, &Path)> = Vec::new();
        let collection_prev = side_name(collection, "prev", self.call);
        let mut result = Ok(());
        if candidate_exists(collection) {
            match rename(collection, &collection_prev) {
                Ok(()) => set_aside.push((collection_prev, collection)),
                Err(e) => result = Err(format!("set the earlier `{}` aside: {e}", collection.display())),
            }
        }
        if result.is_ok() {
            for entry in &self.files {
                let path = entry.final_path.as_path();
                if path != collection && candidate_exists(path) {
                    let prev = side_name(path, "prev", self.call);
                    if let Err(e) = rename(path, &prev) {
                        result = Err(format!("set the earlier `{}` aside: {e}", path.display()));
                        break;
                    }
                    set_aside.push((prev, path));
                }
                if let Err(e) = rename(&entry.staged_path, path) {
                    result = Err(format!("write `{}`: {e}", path.display()));
                    break;
                }
                placed.push(path);
            }
        }
        match result {
            Ok(()) => {
                for (prev, _) in &set_aside {
                    discard(prev);
                }
                sync_parent_dir(collection);
                self.committed = true;
                Ok(self.total_bytes())
            }
            Err(why) => {
                for path in placed.iter().rev() {
                    discard(path);
                }
                let mut unrestored = Vec::new();
                for (prev, path) in set_aside.iter().rev() {
                    if let Err(e) = rename(prev, path) {
                        unrestored.push(format!("the earlier `{}` is kept as `{}` ({e})", path.display(), prev.display()));
                    }
                }
                // `Drop` removes any remaining staged files.
                if unrestored.is_empty() { Err(why) } else { Err(format!("{why}; {}", unrestored.join("; "))) }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for StagedFileBatch {
    fn drop(&mut self) {
        if !self.committed {
            for entry in &self.files {
                discard(&entry.staged_path);
            }
        }
    }
}

/// Write `bytes` to `writer` in chunks while polling `cancel` between chunks.
fn write_chunks_cancel(writer: &mut dyn std::io::Write, bytes: &[u8], cancel: Option<&CancelHandle>) -> Result<(), String> {
    const CHUNK: usize = 256 * 1024;
    if bytes.is_empty() {
        return check_cancelled(cancel);
    }
    for chunk in bytes.chunks(CHUNK) {
        check_cancelled(cancel)?;
        writer.write_all(chunk).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Atomically link `staged` to `target` without overwriting an existing file (`AlreadyExists` if
/// taken). Falls back to exclusive streaming copy (`create_new(true)`) on filesystems without hard
/// links (e.g., FAT/exFAT or some network shares).
#[cfg(not(target_arch = "wasm32"))]
fn claim_staged_file(staged: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(staged, target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(e)
            if matches!(e.kind(), std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::CrossesDevices)
                || (cfg!(unix) && matches!(e.raw_os_error(), Some(1 | 18 | 45 | 95))) =>
        {
            let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(target)?;
            let mut src = std::fs::File::open(staged)?;
            let copy_res = std::io::copy(&mut src, &mut dst).and_then(|_| sync_file(&dst));
            drop(dst);
            if let Err(err) = copy_res {
                discard(target);
                return Err(err);
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Only an explicit destination opts in to replacement. The first default export keeps its
/// familiar name. Competing writers and repeated exports get a solve-specific suffix.
///
/// # Errors
/// The destination is unavailable or the file could not be published.
pub fn publish(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    extension: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    publish_with_cancel(cache_dir, explicit, study_id, solve_hash, extension, bytes, None)
}

/// [`publish`] with synchronized cancellation and commit gating (E2): cancellation during staging
/// aborts without modifying or creating the destination file and removes staged temporary files;
/// once atomic publication begins, cancellation returns `false` and publication completes cleanly.
///
/// # Errors
/// Cancelled before commit, destination unavailable, or write failed.
pub fn publish_with_cancel(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    extension: &str,
    bytes: &[u8],
    cancel: Option<&CancelHandle>,
) -> Result<PathBuf, String> {
    let (path, _) =
        publish_streamed_with_cancel(cache_dir, explicit, study_id, solve_hash, extension, cancel, |w| write_chunks_cancel(w, bytes, cancel))?;
    Ok(path)
}

/// Stream a single file directly into a staged temporary file on disk (native) or VFS (`wasm32`),
/// checking `cancel` during generation and synchronizing publication through
/// [`CancelHandle::try_begin_commit`]. Returns `(published_path, bytes_written)`.
///
/// # Errors
/// Cancelled before commit, destination unavailable, payload callback failed, or write failed.
pub fn publish_streamed_with_cancel(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    extension: &str,
    cancel: Option<&CancelHandle>,
    write_payload: impl FnOnce(&mut dyn std::io::Write) -> Result<(), String>,
) -> Result<(PathBuf, usize), String> {
    check_cancelled(cancel)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(path) = explicit {
            vfs::check_not_read_only(&path.to_string_lossy()).map_err(|e| format!("write `{}`: {e}", path.display()))?;
            let target = safe_write::atomic_write_path(path).map_err(|e| format!("write `{}`: {e}", path.display()))?;
            if is_folder(&target) {
                return Err(format!("`{}` is a folder, so the export cannot write a file there", path.display()));
            }
            ensure_parent_dir(&target)?;
            let mut batch = StagedFileBatch::new();
            batch.stage_with(target, cancel, write_payload)?;
            let bytes = batch.commit_single_replace(cancel)?;
            return Ok((path.to_owned(), bytes));
        }

        let path = default_export_path(cache_dir, study_id, extension)?;
        ensure_parent_dir(&path)?;
        let stem = sanitize_file_stem(study_id);
        let key: String = sanitize_file_stem(solve_hash).chars().take(12).collect();
        let ext = sanitize_file_stem(extension);

        let mut batch = StagedFileBatch::new();
        let bytes = batch.stage_with(path.clone(), cancel, write_payload)?;
        let Some(staged_path) = batch.files().first().map(|f| f.staged_path.clone()) else {
            return Err(format!("write `{}`: staged file missing", path.display()));
        };
        let _commit = acquire_commit(cancel)?;
        let mut candidate = path.clone();
        for i in 1..=10_000 {
            if !candidate_exists(&candidate) {
                match claim_staged_file(&staged_path, &candidate) {
                    Ok(()) => {
                        sync_parent_dir(&candidate);
                        // Drop `batch` uncommitted so it unlinks the temporary `staged_path` while
                        // leaving the hard-linked/copied `candidate` intact.
                        return Ok((candidate, bytes));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("write `{}`: {e}", candidate.display())),
                }
            }
            candidate = path.with_file_name(format!("{stem}-{key}-{i}.{ext}"));
        }
        Err(format!("No unused export name for `{}`", path.display()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut buf = Vec::new();
        write_payload(&mut buf)?;
        let _commit = acquire_commit(cancel)?;
        if let Some(path) = explicit {
            ensure_parent_dir(path)?;
            safe_write::write_atomic(path, &buf, false).map_err(|e| format!("write `{}`: {e}", path.display()))?;
            return Ok((path.to_owned(), buf.len()));
        }
        let path = default_export_path(cache_dir, study_id, extension)?;
        ensure_parent_dir(&path)?;
        let stem = sanitize_file_stem(study_id);
        let key: String = sanitize_file_stem(solve_hash).chars().take(12).collect();
        let ext = sanitize_file_stem(extension);
        let mut candidate = path.clone();
        for i in 1..=10_000 {
            if !candidate_exists(&candidate) {
                match safe_write::create_atomic(&candidate, &buf) {
                    Ok(()) => return Ok((candidate, buf.len())),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("write `{}`: {e}", candidate.display())),
                }
            }
            candidate = path.with_file_name(format!("{stem}-{key}-{i}.{ext}"));
        }
        Err(format!("No unused export name for `{}`", path.display()))
    }
}

/// A published frame series: the `.pvd` collection, how many frame files it lists, and the bytes
/// written (frames plus collection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedSeries {
    pub pvd: PathBuf,
    pub frames: usize,
    pub bytes: usize,
}

/// Publish a frame series: one `.vtu` per entry of `frames` beside a ParaView `.pvd` collection
/// that names each at its `timesteps` entry.
///
/// Prefer [`publish_series_streamed`] for large animations so expanded ASCII frames are streamed
/// one at a time directly to disk rather than held simultaneously in memory.
///
/// # Errors
/// The frame and timestep counts differ, the explicit path is not a `.pvd` file name, a name is
/// unavailable, or a file cannot be written.
pub fn publish_series(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    frames: &[String],
    timesteps: &[f64],
) -> Result<PublishedSeries, String> {
    publish_series_with_cancel(cache_dir, explicit, study_id, solve_hash, frames, timesteps, None)
}

/// [`publish_series`] with synchronized cancellation and commit gating (E2).
///
/// # Errors
/// Cancelled before commit, count mismatch, invalid path, or write failure.
pub fn publish_series_with_cancel(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    frames: &[String],
    timesteps: &[f64],
    cancel: Option<&CancelHandle>,
) -> Result<PublishedSeries, String> {
    publish_series_streamed(cache_dir, explicit, study_id, solve_hash, frames.len(), timesteps, cancel, |k, w| {
        let text = frames.get(k).ok_or_else(|| format!("missing frame {k} of {}", frames.len()))?;
        write_chunks_cancel(w, text.as_bytes(), cancel)
    })
}

/// Stream-publish a frame series one frame at a time directly into staged temporary files on disk
/// (`BufWriter<File>` on native targets; single reusable buffer to VFS on `wasm32`), keeping only
/// staged paths, target paths, and byte lengths in memory (G1) and synchronizing cancellation with
/// final atomic publication (E2).
///
/// `write_frame(frame_idx, writer)` is called once per frame in `0..frame_count`, writing that
/// single frame's `.vtu` bytes directly into `writer`.
///
/// # Errors
/// `frame_count != timesteps.len()`, cancelled before commit, invalid explicit `.pvd` path, a
/// frame callback error, or a filesystem write/rename error (with rollback of staged/earlier files).
#[allow(clippy::too_many_arguments)]
pub fn publish_series_streamed(
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    frame_count: usize,
    timesteps: &[f64],
    cancel: Option<&CancelHandle>,
    write_frame: impl FnMut(usize, &mut dyn std::io::Write) -> Result<(), String>,
) -> Result<PublishedSeries, String> {
    if frame_count != timesteps.len() {
        return Err(format!("{frame_count} frames for {} timesteps", timesteps.len()));
    }
    check_cancelled(cancel)?;
    match explicit {
        Some(path) => publish_explicit_series_streamed(collection_path(path)?, frame_count, timesteps, cancel, write_frame),
        None => publish_default_series_streamed(cache_dir, study_id, solve_hash, frame_count, timesteps, cancel, write_frame),
    }
}

/// The `.pvd` collection an explicit all-frames `out_path` names. A missing extension gets `.pvd`;
/// `.pvd` in any letter case is kept. Anything else is refused: a folder (`out/`, or a path that is
/// one already) and a path with no file name (`..`, empty), and a file whose extension is not
/// `.pvd` (a collection written as `run.vtu` would not open in ParaView).
fn collection_path(path: &Path) -> Result<PathBuf, String> {
    let raw = path.display().to_string();
    if raw.ends_with(['/', '\\']) || is_folder(path) {
        return Err(format!("`{raw}` is a folder: an all-frames export needs a `.pvd` file name, such as `{raw}run.pvd`"));
    }
    if path.file_name().is_none() {
        return Err(format!("`{raw}` has no file name: give a `.pvd` file name"));
    }
    match path.extension() {
        None => Ok(path.with_extension("pvd")),
        Some(ext) if ext.eq_ignore_ascii_case("pvd") => Ok(path.to_owned()),
        Some(_) => Err(format!(
            "an all-frames export writes a ParaView collection, so `{raw}` must end in `.pvd` (try `{}`)",
            path.with_extension("pvd").display()
        )),
    }
}

/// The explicit series: validate destination paths first, stream each frame directly into a staged
/// temporary file (one frame in flight at a time), write the `.pvd` collection into a staged file
/// last, then atomically commit the batch with rollback and cancellation gating.
fn publish_explicit_series_streamed(
    pvd: PathBuf,
    frame_count: usize,
    timesteps: &[f64],
    cancel: Option<&CancelHandle>,
    mut write_frame: impl FnMut(usize, &mut dyn std::io::Write) -> Result<(), String>,
) -> Result<PublishedSeries, String> {
    let stem =
        pvd.file_stem().map(|s| s.to_string_lossy().into_owned()).ok_or_else(|| format!("export name `{}` has no file name", pvd.display()))?;
    let dir = folder_of(&pvd);
    let names: Vec<String> = (0..frame_count).map(|k| format!("{stem}_{k:04}.vtu")).collect();
    let paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
    if let Some(folder) = paths.iter().chain(std::iter::once(&pvd)).find(|p| is_folder(p)) {
        return Err(format!("`{}` is a folder, so the series cannot write a file there", folder.display()));
    }
    let collection = crate::export_vtu::pvd_collection_string(&names, timesteps)?;
    ensure_parent_dir(&pvd)?;

    #[cfg(not(target_arch = "wasm32"))]
    let bytes = {
        let mut batch = StagedFileBatch::new();
        for (k, path) in paths.into_iter().enumerate() {
            batch.stage_with(path, cancel, |w| write_frame(k, w))?;
        }
        batch.stage_bytes(pvd.clone(), collection.as_bytes(), cancel)?;
        batch.commit_series_replace(cancel)?
    };

    // The browser keeps files in memory and hands every name written to the page: reuse a single
    // byte buffer across frames so only one frame is held in memory at a time, writing frames first
    // and the collection last.
    #[cfg(target_arch = "wasm32")]
    let bytes = {
        let _commit = acquire_commit(cancel)?;
        let mut buf = Vec::new();
        let mut total = 0usize;
        for (k, path) in paths.iter().enumerate() {
            buf.clear();
            write_frame(k, &mut buf)?;
            safe_write::write_atomic(path, &buf, false).map_err(|e| format!("write `{}`: {e}", path.display()))?;
            total = total.saturating_add(buf.len());
        }
        safe_write::write_atomic(&pvd, collection.as_bytes(), false).map_err(|e| format!("write `{}`: {e}", pvd.display()))?;
        total.saturating_add(collection.len())
    };
    Ok(PublishedSeries { pvd, frames: frame_count, bytes })
}

/// The default series: stream each frame once into a staged temporary file on disk, acquire the
/// commit gate, then claim the first stem whose collection and frame names are all free exclusively
/// via atomic hard-link (or exclusive copy fallback), writing `.pvd` last.
fn publish_default_series_streamed(
    cache_dir: Option<&str>,
    study_id: &str,
    solve_hash: &str,
    frame_count: usize,
    timesteps: &[f64],
    cancel: Option<&CancelHandle>,
    mut write_frame: impl FnMut(usize, &mut dyn std::io::Write) -> Result<(), String>,
) -> Result<PublishedSeries, String> {
    let first = default_export_path(cache_dir, study_id, "pvd")?;
    ensure_parent_dir(&first)?;
    let dir = folder_of(&first);
    let stem = sanitize_file_stem(study_id);
    let key: String = sanitize_file_stem(solve_hash).chars().take(12).collect();

    #[cfg(not(target_arch = "wasm32"))]
    {
        // Stream every frame once into staged temp files in `<cache>/exports`. Frame bytes do not
        // depend on the final stem, so an AlreadyExists collision retries cheaply without re-rendering.
        let mut batch = StagedFileBatch::new();
        for k in 0..frame_count {
            let placeholder = dir.join(format!("{stem}_{k:04}.vtu"));
            batch.stage_with(placeholder, cancel, |w| write_frame(k, w))?;
        }
        let frames_bytes = batch.total_bytes();
        let _commit = acquire_commit(cancel)?;

        for i in 0..=10_000usize {
            let base = if i == 0 { stem.clone() } else { format!("{stem}-{key}-{i}") };
            let pvd = dir.join(format!("{base}.pvd"));
            let names: Vec<String> = (0..frame_count).map(|k| format!("{base}_{k:04}.vtu")).collect();
            if candidate_exists(&pvd) || names.iter().any(|n| candidate_exists(&dir.join(n))) {
                continue;
            }
            let collection = crate::export_vtu::pvd_collection_string(&names, timesteps)?;
            match claim_staged_series(&pvd, &dir, &names, batch.files(), &collection) {
                Ok(collection_bytes) => {
                    sync_parent_dir(&pvd);
                    // Drop `batch` uncommitted to unlink temporary `.stage-*` names while leaving
                    // every hard-linked/copied final frame file intact.
                    return Ok(PublishedSeries { pvd, frames: frame_count, bytes: frames_bytes.saturating_add(collection_bytes) });
                }
                Err(SeriesClaim::Taken) => {}
                Err(SeriesClaim::Failed(why)) => return Err(why),
            }
        }
        Err(format!("No unused export name for `{}`", first.display()))
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _commit = acquire_commit(cancel)?;
        for i in 0..=10_000usize {
            let base = if i == 0 { stem.clone() } else { format!("{stem}-{key}-{i}") };
            let pvd = dir.join(format!("{base}.pvd"));
            let names: Vec<String> = (0..frame_count).map(|k| format!("{base}_{k:04}.vtu")).collect();
            if candidate_exists(&pvd) || names.iter().any(|n| candidate_exists(&dir.join(n))) {
                continue;
            }
            let collection = crate::export_vtu::pvd_collection_string(&names, timesteps)?;
            let mut buf = Vec::new();
            let mut total = 0usize;
            for (k, name) in names.iter().enumerate() {
                buf.clear();
                write_frame(k, &mut buf)?;
                let target = dir.join(name);
                safe_write::create_atomic(&target, &buf).map_err(|e| format!("write `{}`: {e}", target.display()))?;
                total = total.saturating_add(buf.len());
            }
            safe_write::create_atomic(&pvd, collection.as_bytes()).map_err(|e| format!("write `{}`: {e}", pvd.display()))?;
            return Ok(PublishedSeries { pvd, frames: frame_count, bytes: total.saturating_add(collection.len()) });
        }
        Err(format!("No unused export name for `{}`", first.display()))
    }
}

/// Why a default series could not claim its names.
#[cfg(not(target_arch = "wasm32"))]
enum SeriesClaim {
    /// A name was taken after the check: the series moves on to another stem.
    Taken,
    Failed(String),
}

/// Claim every staged frame, then the collection, exclusively. On any refusal, the target names
/// this call claimed are removed again while staged source files remain intact for retry.
#[cfg(not(target_arch = "wasm32"))]
fn claim_staged_series(pvd: &Path, dir: &Path, names: &[String], staged: &[StagedFile], collection: &str) -> Result<usize, SeriesClaim> {
    let mut claimed: Vec<PathBuf> = Vec::with_capacity(names.len() + 1);
    for (name, file) in names.iter().zip(staged) {
        let target = dir.join(name);
        if let Err(e) = claim_staged_file(&file.staged_path, &target) {
            for path in &claimed {
                discard(path);
            }
            return if e.kind() == std::io::ErrorKind::AlreadyExists {
                Err(SeriesClaim::Taken)
            } else {
                Err(SeriesClaim::Failed(format!("write `{}`: {e}", target.display())))
            };
        }
        claimed.push(target);
    }
    if let Err(e) = safe_write::create_atomic(pvd, collection.as_bytes()) {
        for path in &claimed {
            discard(path);
        }
        return if e.kind() == std::io::ErrorKind::AlreadyExists {
            Err(SeriesClaim::Taken)
        } else {
            Err(SeriesClaim::Failed(format!("write `{}`: {e}", pvd.display())))
        };
    }
    Ok(collection.len())
}

/// Test-only helper exercising failure injection across staging and atomic series replacement.
#[cfg(all(test, not(target_arch = "wasm32")))]
fn replace_series(
    files: &[(&Path, &[u8])],
    stage: &mut dyn FnMut(&Path, &[u8]) -> std::io::Result<()>,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<usize, String> {
    let mut batch = StagedFileBatch::new();
    for &(path, bytes) in files {
        let tmp = side_name(path, "stage", batch.call);
        let written = stage(&tmp, bytes).and_then(|()| {
            let len = std::fs::metadata(&tmp)?.len();
            if len == bytes.len() as u64 { Ok(()) } else { Err(std::io::Error::other(format!("only {len} of {} bytes were written", bytes.len()))) }
        });
        if let Err(e) = written {
            discard(&tmp);
            return Err(format!("write `{}`: {e}", path.display()));
        }
        batch.files.push(StagedFile { staged_path: tmp, final_path: path.to_path_buf(), byte_len: bytes.len() });
    }
    batch.commit_series_replace_with(None, rename, None)
}

/// Test-only helper verifying partial default-series rollback when a claim collides.
#[cfg(all(test, not(target_arch = "wasm32")))]
fn claim_series(pvd: &Path, dir: &Path, names: &[String], frames: &[String], collection: &str) -> Result<usize, SeriesClaim> {
    let mut batch = StagedFileBatch::new();
    for (name, text) in names.iter().zip(frames) {
        if let Err(why) = batch.stage_bytes(dir.join(name), text.as_bytes(), None) {
            return Err(SeriesClaim::Failed(why));
        }
    }
    let frames_bytes = batch.total_bytes();
    claim_staged_series(pvd, dir, names, batch.files(), collection).map(|c| frames_bytes + c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_exports_never_replace_another_study_or_an_earlier_frame() {
        let dir = std::env::temp_dir().join(format!("fx-publication-same-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.to_str();
        for ext in ["html", "vtu", "stl"] {
            // Two distinct documents sharing the same study id (`bar`) and repeated writes.
            let doc_a_first = publish(cache, None, "bar", "aaaa111122223333", ext, b"doc-a-first").unwrap();
            let doc_b_first = publish(cache, None, "bar", "bbbb444455556666", ext, b"doc-b-first").unwrap();
            let doc_b_repeat = publish(cache, None, "bar", "bbbb444455556666", ext, b"doc-b-repeat").unwrap();
            let doc_a_repeat = publish(cache, None, "bar", "aaaa111122223333", ext, b"doc-a-repeat").unwrap();

            assert_eq!(doc_a_first, dir.join("exports").join(format!("bar.{ext}")));
            assert_eq!(doc_b_first, dir.join("exports").join(format!("bar-bbbb44445555-1.{ext}")));
            assert_eq!(doc_b_repeat, dir.join("exports").join(format!("bar-bbbb44445555-2.{ext}")));
            assert_eq!(doc_a_repeat, dir.join("exports").join(format!("bar-aaaa11112222-1.{ext}")));

            assert_eq!(std::fs::read(&doc_a_first).unwrap(), b"doc-a-first");
            assert_eq!(std::fs::read(&doc_b_first).unwrap(), b"doc-b-first");
            assert_eq!(std::fs::read(&doc_b_repeat).unwrap(), b"doc-b-repeat");
            assert_eq!(std::fs::read(&doc_a_repeat).unwrap(), b"doc-a-repeat");

            // An explicit destination retains atomic replacement without touching siblings.
            let replaced = publish(cache, Some(&doc_a_first), "bar", "cccc777788889999", ext, b"replacement").unwrap();
            assert_eq!(replaced, doc_a_first);
            assert_eq!(std::fs::read(&doc_a_first).unwrap(), b"replacement");
            assert_eq!(std::fs::read(&doc_b_first).unwrap(), b"doc-b-first");
            assert_eq!(std::fs::read(&doc_b_repeat).unwrap(), b"doc-b-repeat");
            assert_eq!(std::fs::read(&doc_a_repeat).unwrap(), b"doc-a-repeat");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_exports_are_atomic_under_concurrent_writers_and_existing_collisions() {
        let dir = std::env::temp_dir().join(format!("fx-publication-concurrent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache_str = dir.to_string_lossy().into_owned();

        // An existing directory at the default path is skipped untouched.
        let blocked = dir.join("exports").join("blocked.html");
        std::fs::create_dir_all(&blocked).unwrap();
        let written = publish(Some(&cache_str), None, "blocked", "deadbeef01234567", "html", b"<html/>").unwrap();
        assert_ne!(written, blocked);
        assert!(blocked.is_dir());
        assert_eq!(std::fs::read(&written).unwrap(), b"<html/>");

        // Concurrent writers racing on the same study id and solve hash get distinct intact files.
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut handles = Vec::new();
        for i in 0..6usize {
            let cache = cache_str.clone();
            let b = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let payload = format!("writer-{i}-{}", "x".repeat(4096));
                b.wait();
                let path = publish(Some(&cache), None, "race", "facefeed12345678", "html", payload.as_bytes()).unwrap();
                (path, payload)
            }));
        }
        let mut seen = std::collections::BTreeSet::new();
        for handle in handles {
            let (path, payload) = handle.join().unwrap();
            assert!(seen.insert(path.clone()), "duplicate published path {}", path.display());
            assert_eq!(std::fs::read(&path).unwrap(), payload.as_bytes());
        }
        assert_eq!(seen.len(), 6);
        let temps: Vec<_> = std::fs::read_dir(dir.join("exports"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(temps.is_empty(), "leftover temp files: {temps:?}");

        // Hostile study ids and solve hashes stay inside `<cache>/exports`.
        let sanitized = publish(Some(&cache_str), None, "../escape/study", "///", "html", b"safe").unwrap();
        assert_eq!(sanitized.parent(), Some(dir.join("exports").as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn frame_series_publish_beside_one_collection_and_repeats_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("fx-publication-series-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.to_str();
        let exports = dir.join("exports");
        let frames: Vec<String> = (0..3).map(|k| format!("<frame {k}/>")).collect();
        let steps = [0.0, 0.5, 1.0];

        let first = publish_series(cache, None, "drop", "aaaa111122223333", &frames, &steps).unwrap();
        assert_eq!(first.pvd, exports.join("drop.pvd"));
        assert_eq!(first.frames, 3);
        let pvd = std::fs::read_to_string(&first.pvd).unwrap();
        assert_eq!(pvd.matches("<DataSet ").count(), 3);
        let mut total = pvd.len();
        for (k, text) in frames.iter().enumerate() {
            let name = format!("drop_{k:04}.vtu");
            assert!(pvd.contains(&format!("file=\"{name}\"")), "{pvd}");
            assert_eq!(std::fs::read_to_string(exports.join(&name)).unwrap(), *text);
            total += text.len();
        }
        assert_eq!(first.bytes, total, "every frame and the collection are counted");

        // A repeat of the same study gets its own collection and frames; the first is untouched.
        let second = publish_series(cache, None, "drop", "bbbb444455556666", &frames, &steps).unwrap();
        assert_eq!(second.pvd, exports.join("drop-bbbb44445555-1.pvd"));
        let second_pvd = std::fs::read_to_string(&second.pvd).unwrap();
        assert!(second_pvd.contains("file=\"drop-bbbb44445555-1_0002.vtu\""), "{second_pvd}");
        assert_eq!(std::fs::read_to_string(&first.pvd).unwrap(), pvd);
        assert_eq!(std::fs::read_to_string(exports.join("drop_0002.vtu")).unwrap(), frames[2]);

        // An explicit collection path: its frames sit beside it and replace earlier ones.
        let explicit = dir.join("out").join("run.pvd");
        let replaced = publish_series(cache, Some(&explicit), "drop", "cccc", &frames[..2], &steps[..2]).unwrap();
        assert_eq!(replaced.pvd, explicit);
        assert_eq!(std::fs::read_to_string(dir.join("out").join("run_0001.vtu")).unwrap(), frames[1]);
        assert!(!dir.join("out").join("run_0002.vtu").exists());

        // Frames and timesteps that disagree are refused before anything is written.
        assert!(publish_series(cache, None, "mismatch", "dddd", &frames, &steps[..1]).is_err());
        assert!(!exports.join("mismatch.pvd").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_series_takes_a_free_stem_when_a_frame_name_is_taken() {
        let dir = std::env::temp_dir().join(format!("fx-publication-stem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.to_str();
        let exports = dir.join("exports");
        let frames: Vec<String> = (0..3).map(|k| format!("<frame {k}/>")).collect();
        let steps = [0.0, 0.5, 1.0];

        // A single export of study `a_0000` took `a_0000.vtu`, the first frame name of study `a`.
        let single = publish(cache, None, "a_0000", "aaaa111122223333", "vtu", b"single").unwrap();
        assert_eq!(single, exports.join("a_0000.vtu"));

        // The series for `a` cannot use `a.pvd`'s frame names, so it takes the next free stem.
        let series = publish_series(cache, None, "a", "bbbb444455556666", &frames, &steps).unwrap();
        assert_eq!(series.pvd, exports.join("a-bbbb44445555-1.pvd"));
        assert!(!exports.join("a.pvd").exists(), "no half-named collection");
        assert!(!exports.join("a_0001.vtu").exists(), "no frame of the first stem");
        assert_eq!(std::fs::read_to_string(exports.join("a-bbbb44445555-1_0002.vtu")).unwrap(), frames[2]);
        assert_eq!(std::fs::read(&single).unwrap(), b"single", "the single export is untouched");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_default_series_whose_claims_are_refused_leaves_no_partial_series() {
        let dir = std::env::temp_dir().join(format!("fx-publication-claim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exports = dir.join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        let names: Vec<String> = (0..2).map(|k| format!("race_{k:04}.vtu")).collect();
        let frames: Vec<String> = vec!["<f0/>".into(), "<f1/>".into()];
        // The collection name is taken after the check: the frames claimed before it are removed.
        let taken = exports.join("race.pvd");
        std::fs::write(&taken, b"someone else's").unwrap();
        let claim = claim_series(&taken, &exports, &names, &frames, "<collection/>");
        assert!(matches!(claim, Err(SeriesClaim::Taken)));
        assert!(!exports.join("race_0000.vtu").exists() && !exports.join("race_0001.vtu").exists(), "claimed frames removed");
        assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's", "the other writer's collection is untouched");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_collection_path_must_be_a_pvd_file_name() {
        let dir = std::env::temp_dir().join(format!("fx-publication-explicit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let frames: Vec<String> = vec!["<f0/>".into()];
        let steps = [0.0];
        let names_in_dir = || {
            let mut names: Vec<String> =
                std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };

        // A `.vtu` name would hold a collection that ParaView rejects: refused, nothing written.
        let err = publish_series(None, Some(&dir.join("run.vtu")), "s", "h", &frames, &steps).unwrap_err();
        assert!(err.contains("must end in `.pvd`"), "{err}");
        assert!(names_in_dir().is_empty(), "nothing written: {:?}", names_in_dir());

        // A trailing separator names a folder: refused before the frames would land beside it.
        let folder_text = format!("{}/", dir.join("out").display());
        let err = publish_series(None, Some(Path::new(&folder_text)), "s", "h", &frames, &steps).unwrap_err();
        assert!(err.contains("is a folder"), "{err}");
        assert!(names_in_dir().is_empty(), "no `out` frame or collection: {:?}", names_in_dir());

        // An existing folder at the path is refused too.
        std::fs::create_dir_all(dir.join("taken")).unwrap();
        assert!(publish_series(None, Some(&dir.join("taken")), "s", "h", &frames, &steps).unwrap_err().contains("is a folder"));
        assert!(publish_series(None, Some(Path::new("")), "s", "h", &frames, &steps).is_err());

        // No extension gets `.pvd`, and `.PVD` in any case is kept: the returned path is the collection.
        let bare = publish_series(None, Some(&dir.join("out")), "s", "h", &frames, &steps).unwrap();
        assert_eq!(bare.pvd, dir.join("out.pvd"));
        assert!(dir.join("out_0000.vtu").is_file());
        let upper = publish_series(None, Some(&dir.join("UP.PVD")), "s", "h", &frames, &steps).unwrap();
        assert_eq!(upper.pvd, dir.join("UP.PVD"));
        assert!(dir.join("UP_0000.vtu").is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The files in `dir`, sorted, with their contents.
    fn listing(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap_or_default()))
            .collect();
        files.sort();
        files
    }

    /// E2: replacing an explicit series stages every file before touching the earlier one. A
    /// write that fails part way, or a move into place that fails part way, leaves the earlier
    /// 3-frame series exactly as it was (collection and frames readable) and nothing new behind.
    #[test]
    fn a_failed_explicit_series_keeps_the_earlier_series_readable() {
        let dir = std::env::temp_dir().join(format!("fx-publication-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pvd = dir.join("run.pvd");
        let old: Vec<String> = (0..3).map(|k| format!("<old frame {k}/>")).collect();
        let first = publish_series(None, Some(&pvd), "s", "h", &old, &[0.0, 0.5, 1.0]).unwrap();
        assert_eq!(first.frames, 3);
        let before = listing(&dir);
        assert_eq!(before.len(), 4, "{before:?}");

        let new: Vec<String> = (0..3).map(|k| format!("<new frame {k} with more text/>")).collect();
        let names: Vec<String> = (0..3).map(|k| format!("run_{k:04}.vtu")).collect();
        let collection = crate::export_vtu::pvd_collection_string(&names, &[0.0, 1.0, 2.0]).unwrap();
        let paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
        let mut files: Vec<(&Path, &[u8])> = paths.iter().map(PathBuf::as_path).zip(new.iter().map(String::as_bytes)).collect();
        files.push((pvd.as_path(), collection.as_bytes()));
        let real_stage = |path: &Path, bytes: &[u8]| safe_write::create_atomic(path, bytes);
        let real_move = |from: &Path, to: &Path| std::fs::rename(from, to);

        // The second frame cannot be written.
        let mut writes = 0;
        let mut failing_stage = |path: &Path, bytes: &[u8]| {
            writes += 1;
            if writes == 2 { Err(std::io::Error::other("disk full")) } else { real_stage(path, bytes) }
        };
        let err = replace_series(&files, &mut failing_stage, &mut { real_move }).unwrap_err();
        assert!(err.contains("run_0001.vtu") && err.contains("disk full"), "{err}");
        assert_eq!(listing(&dir), before, "a failed write leaves the earlier series and nothing else");

        // A short write is caught before anything moves.
        let mut short_stage = |path: &Path, bytes: &[u8]| real_stage(path, &bytes[..bytes.len() / 2]);
        let err = replace_series(&files, &mut short_stage, &mut { real_move }).unwrap_err();
        assert!(err.contains("bytes were written"), "{err}");
        assert_eq!(listing(&dir), before);

        // Every file is staged, two frames are in place, and moving the third one fails.
        let mut moves = 0;
        let mut failing_move = |from: &Path, to: &Path| {
            if to == paths[2].as_path() {
                moves += 1;
                if moves == 1 {
                    return Err(std::io::Error::other("device busy"));
                }
            }
            real_move(from, to)
        };
        let err = replace_series(&files, &mut { real_stage }, &mut failing_move).unwrap_err();
        assert!(err.contains("run_0002.vtu") && err.contains("device busy"), "{err}");
        assert_eq!(listing(&dir), before, "the moved frames are put back and the earlier collection returns");

        // The same replacement without a failure lands whole, with nothing staged left over.
        let done = publish_series(None, Some(&pvd), "s", "h", &new, &[0.0, 1.0, 2.0]).unwrap();
        assert_eq!(done.frames, 3);
        let after = listing(&dir);
        assert_eq!(after.len(), 4, "no staged or set-aside copies left: {after:?}");
        assert_eq!(std::fs::read_to_string(&pvd).unwrap(), collection);
        assert_eq!(std::fs::read_to_string(&paths[1]).unwrap(), new[1]);

        // When an earlier file cannot be put back either, the error says where it was kept.
        let mut stuck_move = |from: &Path, to: &Path| {
            let restoring = from.file_name().is_some_and(|n| n.to_string_lossy().contains(".prev-"));
            if to == paths[2].as_path() && !restoring {
                return Err(std::io::Error::other("device busy"));
            }
            if to == pvd.as_path() && restoring {
                return Err(std::io::Error::other("read-only folder"));
            }
            real_move(from, to)
        };
        let err = replace_series(&files, &mut { real_stage }, &mut stuck_move).unwrap_err();
        assert!(err.contains("device busy") && err.contains("is kept as") && err.contains("read-only folder"), "{err}");
        let kept: Vec<(String, Vec<u8>)> = listing(&dir).into_iter().filter(|(n, _)| n.starts_with(".run.pvd.prev-")).collect();
        assert_eq!(kept.len(), 1, "{err}");
        assert_eq!(kept[0].1, collection.as_bytes(), "the earlier collection is intact under its kept name");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A write after cancellation fails at once through `write!`/`write_all` instead of being
    /// retried forever (an `Interrupted` error kind would make `write_all` spin).
    #[test]
    fn a_cancelled_writer_fails_write_all_instead_of_spinning() {
        use std::io::Write as _;
        let cancel = CancelHandle::new();
        let mut sink = Vec::new();
        let mut w = CancelCountingWriter::new(&mut sink, Some(&cancel));
        assert!(write!(w, "first").is_ok());
        assert!(cancel.try_cancel());
        w.since_check = CANCEL_CHECK_INTERVAL;
        let err = write!(w, "after cancel").expect_err("a cancelled write must fail");
        assert_ne!(err.kind(), std::io::ErrorKind::Interrupted);
        assert!(w.was_cancelled());
        assert!(w.flush().is_err_and(|e| e.kind() != std::io::ErrorKind::Interrupted));
    }

    /// E2: barrier-synchronized cancellation during staging (before commit) leaves earlier files
    /// completely untouched and removes every staged temp file; cancellation once commit enters
    /// returns `false` and the replacement series lands atomically.
    #[test]
    fn staged_series_cancel_before_and_during_commit_is_consistent() {
        use std::sync::{Arc, Barrier};

        let dir = std::env::temp_dir().join(format!("fx-publication-e2-series-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pvd = dir.join("anim.pvd");
        let old: Vec<String> = (0..4).map(|k| format!("<old-frame-{k}/>")).collect();
        let steps = [0.0, 1.0, 2.0, 3.0];
        publish_series(None, Some(&pvd), "s", "h", &old, &steps).unwrap();
        let before = listing(&dir);

        // 1. Cancel midway through frame staging: earlier series untouched, zero temp files left.
        let cancel_mid = CancelHandle::new();
        let at_frame2 = Arc::new(Barrier::new(2));
        let after_cancel = Arc::new(Barrier::new(2));
        let handle = {
            let pvd = pvd.clone();
            let cancel = cancel_mid.clone();
            let at = Arc::clone(&at_frame2);
            let cont = Arc::clone(&after_cancel);
            std::thread::spawn(move || {
                publish_series_streamed(None, Some(&pvd), "s", "h2", 4, &steps, Some(&cancel), |k, w| {
                    if k == 2 {
                        at.wait();
                        cont.wait();
                    }
                    write!(w, "<new-frame-{k}/>").map_err(|e| e.to_string())
                })
            })
        };
        at_frame2.wait();
        assert!(cancel_mid.try_cancel(), "cancel before commit must return true");
        after_cancel.wait();
        let err = handle.join().unwrap().expect_err("cancelled series must abort");
        assert_eq!(err, EXPORT_CANCELLED);
        assert_eq!(listing(&dir), before, "earlier series untouched and zero staged temp files left");

        // 2. Cancel right after entering commit critical section: returns false, series publishes.
        let cancel_late = CancelHandle::new();
        let entered_commit = Arc::new(Barrier::new(2));
        let release_commit = Arc::new(Barrier::new(2));
        let names: Vec<String> = (0..4).map(|k| format!("anim_{k:04}.vtu")).collect();
        let new_collection = crate::export_vtu::pvd_collection_string(&names, &steps).unwrap();
        let handle = {
            let dir = dir.clone();
            let pvd = pvd.clone();
            let names = names.clone();
            let new_collection = new_collection.clone();
            let cancel = cancel_late.clone();
            let entered = Arc::clone(&entered_commit);
            let release = Arc::clone(&release_commit);
            std::thread::spawn(move || {
                let mut batch = StagedFileBatch::new();
                for (k, name) in names.iter().enumerate() {
                    batch.stage_bytes(dir.join(name), format!("<committed-frame-{k}/>").as_bytes(), Some(&cancel))?;
                }
                batch.stage_bytes(pvd, new_collection.as_bytes(), Some(&cancel))?;
                batch.commit_series_replace_with(
                    Some(&cancel),
                    &mut |from, to| std::fs::rename(from, to),
                    Some(&mut || {
                        entered.wait();
                        release.wait();
                    }),
                )
            })
        };
        entered_commit.wait();
        assert!(!cancel_late.try_cancel(), "cancel once commit begins must return false");
        release_commit.wait();
        let written = handle.join().unwrap().expect("committed series must finish");
        assert!(written > 0);
        assert_eq!(std::fs::read_to_string(&pvd).unwrap(), new_collection);
        assert_eq!(std::fs::read_to_string(dir.join("anim_0003.vtu")).unwrap(), "<committed-frame-3/>");
        let hidden: Vec<_> = listing(&dir).into_iter().filter(|(n, _)| n.starts_with('.')).collect();
        assert!(hidden.is_empty(), "zero leftover staging/prev files: {hidden:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G1: `publish_series_streamed` stages each frame directly onto disk before the next frame is
    /// even requested, and rolls back cleanly with zero leftover files on mid-series error.
    #[test]
    fn streamed_series_stages_one_frame_at_a_time_and_rolls_back_on_error() {
        let dir = std::env::temp_dir().join(format!("fx-publication-g1-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pvd = dir.join("stream32.pvd");
        let steps: Vec<f64> = (0..32).map(|k| k as f64 * 0.01).collect();

        // Count staged files on disk as each frame callback runs: frame `k` sees exactly `k`
        // previously staged files already on disk (plus its own open staged file = `k + 1`).
        let mut observed_staged = Vec::new();
        let published = publish_series_streamed(None, Some(&pvd), "s", "h", 32, &steps, None, |k, w| {
            let staged_now =
                std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().contains(".stage-")).count();
            observed_staged.push((k, staged_now));
            write!(w, "<streamed-frame-{k}/>").map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(published.frames, 32);
        assert_eq!(observed_staged.len(), 32);
        for (k, staged_now) in observed_staged {
            assert_eq!(staged_now, k + 1, "frame {k} should be streamed directly to disk before frame {}", k + 1);
        }
        let hidden: Vec<_> = listing(&dir).into_iter().filter(|(n, _)| n.starts_with('.')).collect();
        assert!(hidden.is_empty(), "no staged files remain after commit: {hidden:?}");
        let snapshot_good = listing(&dir);

        // An error on frame 15 rolls back all 15 staged temp files and preserves the earlier series.
        let err = publish_series_streamed(None, Some(&pvd), "s", "h2", 32, &steps, None, |k, w| {
            if k == 15 {
                return Err("synthetic frame error".into());
            }
            write!(w, "<broken-frame-{k}/>").map_err(|e| e.to_string())
        })
        .expect_err("mid-series failure must fail");
        assert!(err.contains("synthetic frame error"), "{err}");
        assert_eq!(listing(&dir), snapshot_good, "rollback preserves earlier 32-frame series and leaves zero temp files");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
