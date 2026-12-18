//! One publication rule for window and command exports.
use std::path::{Path, PathBuf};

use solidcraft_engine::io::{safe_write, vfs};

use crate::export_vtu::{default_export_path, sanitize_file_stem};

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

/// Fast pre-check before [`safe_write::create_atomic`]: avoids writing a large temporary file when
/// the candidate name is already taken. Exclusivity is still enforced atomically by `create_atomic`.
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
    if let Some(path) = explicit {
        ensure_parent_dir(path)?;
        safe_write::write_atomic(path, bytes, false).map_err(|e| format!("write `{}`: {e}", path.display()))?;
        return Ok(path.to_owned());
    }
    let path = default_export_path(cache_dir, study_id, extension)?;
    ensure_parent_dir(&path)?;
    let stem = sanitize_file_stem(study_id);
    let key: String = sanitize_file_stem(solve_hash).chars().take(12).collect();
    let ext = sanitize_file_stem(extension);
    let mut candidate = path.clone();
    for i in 1..=10_000 {
        // Avoid a second large temporary write for every existing sibling. create_atomic
        // also enforces exclusivity if another export wins the race after this check.
        if !candidate_exists(&candidate) {
            match safe_write::create_atomic(&candidate, bytes) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("write `{}`: {e}", candidate.display())),
            }
        }
        candidate = path.with_file_name(format!("{stem}-{key}-{i}.{ext}"));
    }
    Err(format!("No unused export name for `{}`", path.display()))
}

/// Remove a file this export created, best effort (a failed series leaves nothing behind).
fn discard(path: &Path) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = std::fs::remove_file(path);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = path;
}

/// The folder a file sits in: `.` for a bare file name.
fn folder_of(path: &Path) -> PathBuf {
    path.parent().filter(|p| !p.as_os_str().is_empty()).map_or_else(|| PathBuf::from("."), Path::to_path_buf)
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
/// Without `explicit`, the series takes the first stem of the exports folder whose collection
/// (`<stem>.pvd`) and frame names (`<stem>_0000.vtu`, …) are all free: a single export of a study
/// named `<stem>_0000` takes `<stem>_0000.vtu`, so this series moves on to `<stem>-<solve>-1`. Every
/// file is claimed exclusively, so a concurrent writer is never overwritten, and a failed series
/// removes what it claimed.
///
/// With `explicit`, the path names the collection and must be a `.pvd` file name: a missing
/// extension gets `.pvd`, any other extension, a folder or a missing file name is refused before
/// anything is written. Its frames sit beside it and replace earlier files of the same names (as an
/// explicit single file does). Every file is first written in full under a hidden temporary name
/// and checked; only then are they moved into place, frames first and the collection last, with
/// the earlier collection set aside meanwhile so no collection points at a half-replaced series. A
/// failed explicit series removes only the files it wrote and puts the earlier series back, so an
/// earlier collection and its frames stay readable. Frame files of an earlier, longer series
/// beyond this one's count are not listed by the new collection and stay.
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
    if frames.len() != timesteps.len() {
        return Err(format!("{} frames for {} timesteps", frames.len(), timesteps.len()));
    }
    match explicit {
        Some(path) => publish_explicit_series(collection_path(path)?, frames, timesteps),
        None => publish_default_series(cache_dir, study_id, solve_hash, frames, timesteps),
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

/// The explicit series: checks first, then [`replace_series`] stages every file and moves the
/// whole series into place, collection last.
fn publish_explicit_series(pvd: PathBuf, frames: &[String], timesteps: &[f64]) -> Result<PublishedSeries, String> {
    let stem =
        pvd.file_stem().map(|s| s.to_string_lossy().into_owned()).ok_or_else(|| format!("export name `{}` has no file name", pvd.display()))?;
    let dir = folder_of(&pvd);
    let names: Vec<String> = (0..frames.len()).map(|k| format!("{stem}_{k:04}.vtu")).collect();
    let paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
    if let Some(folder) = paths.iter().chain(std::iter::once(&pvd)).find(|p| is_folder(p)) {
        return Err(format!("`{}` is a folder, so the series cannot write a file there", folder.display()));
    }
    let collection = crate::export_vtu::pvd_collection_string(&names, timesteps)?;
    ensure_parent_dir(&pvd)?;
    let mut files: Vec<(&Path, &[u8])> = paths.iter().map(PathBuf::as_path).zip(frames.iter().map(String::as_bytes)).collect();
    files.push((pvd.as_path(), collection.as_bytes()));
    #[cfg(not(target_arch = "wasm32"))]
    let bytes = replace_series(&files, &mut |path, bytes| safe_write::create_atomic(path, bytes), &mut |from, to| std::fs::rename(from, to))?;
    // The browser keeps files in memory and hands every name written to the page: no staged
    // names there, each file is written in place, the collection last.
    #[cfg(target_arch = "wasm32")]
    let bytes = {
        let mut total = 0;
        for &(path, bytes) in &files {
            publish(None, Some(path), "", "", "", bytes)?;
            total += bytes.len();
        }
        total
    };
    Ok(PublishedSeries { pvd, frames: frames.len(), bytes })
}

/// A hidden name beside `path` for a staged (`stage`) or set-aside (`prev`) copy, unique to this
/// call so concurrent exports never share one.
#[cfg(not(target_arch = "wasm32"))]
fn side_name(path: &Path, role: &str, call: u64) -> PathBuf {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.{role}-{}-{call}", std::process::id()))
}

/// Replace the files `files` (each final path with its bytes; the collection last) as one series:
/// 1. write every file under a staged name and check its length, so a write that fails or comes
///    up short changes nothing at the final names;
/// 2. set the earlier file at the last name (the collection) aside, so no collection lists a
///    half-replaced series;
/// 3. move each staged file to its final name in order, setting aside any earlier file there.
///
/// A failure at any step removes the staged and moved files this call wrote and moves every
/// set-aside file back, so the earlier series is left as it was. On success the set-aside copies
/// are removed. `stage` and `rename` do the file work (tests inject failures through them).
/// Replacements run one at a time in this process (exports run as background jobs, and two to one
/// path must not interleave their moves). Returns the bytes written.
#[cfg(not(target_arch = "wasm32"))]
fn replace_series(
    files: &[(&Path, &[u8])],
    stage: &mut dyn FnMut(&Path, &[u8]) -> std::io::Result<()>,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<usize, String> {
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(&(collection, _)) = files.last() else {
        return Ok(0);
    };

    // 1. Stage and check every file.
    let mut staged: Vec<PathBuf> = Vec::with_capacity(files.len());
    for &(path, bytes) in files {
        let tmp = side_name(path, "stage", call);
        let written = stage(&tmp, bytes).and_then(|()| {
            let len = std::fs::metadata(&tmp)?.len();
            if len == bytes.len() as u64 { Ok(()) } else { Err(std::io::Error::other(format!("only {len} of {} bytes were written", bytes.len()))) }
        });
        if let Err(e) = written {
            discard(&tmp);
            staged.iter().for_each(|p| discard(p));
            return Err(format!("write `{}`: {e}", path.display()));
        }
        staged.push(tmp);
    }

    // 2. and 3. Move the series into place; remember what to undo.
    let mut placed: Vec<&Path> = Vec::with_capacity(files.len());
    let mut set_aside: Vec<(PathBuf, &Path)> = Vec::new();
    let collection_prev = side_name(collection, "prev", call);
    let mut result = Ok(());
    if candidate_exists(collection) {
        match rename(collection, &collection_prev) {
            Ok(()) => set_aside.push((collection_prev, collection)),
            Err(e) => result = Err(format!("set the earlier `{}` aside: {e}", collection.display())),
        }
    }
    if result.is_ok() {
        for (&(path, _), tmp) in files.iter().zip(&staged) {
            if path != collection && candidate_exists(path) {
                let prev = side_name(path, "prev", call);
                if let Err(e) = rename(path, &prev) {
                    result = Err(format!("set the earlier `{}` aside: {e}", path.display()));
                    break;
                }
                set_aside.push((prev, path));
            }
            if let Err(e) = rename(tmp, path) {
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
            Ok(files.iter().map(|(_, b)| b.len()).sum())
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
            staged.iter().for_each(|p| discard(p));
            if unrestored.is_empty() { Err(why) } else { Err(format!("{why}; {}", unrestored.join("; "))) }
        }
    }
}

/// The default series: the first stem whose collection and frame names are all free, each claimed
/// exclusively. A name taken between the check and the claim moves the series on to the next stem.
fn publish_default_series(
    cache_dir: Option<&str>,
    study_id: &str,
    solve_hash: &str,
    frames: &[String],
    timesteps: &[f64],
) -> Result<PublishedSeries, String> {
    let first = default_export_path(cache_dir, study_id, "pvd")?;
    ensure_parent_dir(&first)?;
    let dir = folder_of(&first);
    let stem = sanitize_file_stem(study_id);
    let key: String = sanitize_file_stem(solve_hash).chars().take(12).collect();
    for i in 0..=10_000usize {
        let base = if i == 0 { stem.clone() } else { format!("{stem}-{key}-{i}") };
        let pvd = dir.join(format!("{base}.pvd"));
        let names: Vec<String> = (0..frames.len()).map(|k| format!("{base}_{k:04}.vtu")).collect();
        if candidate_exists(&pvd) || names.iter().any(|n| candidate_exists(&dir.join(n))) {
            continue;
        }
        let collection = crate::export_vtu::pvd_collection_string(&names, timesteps)?;
        match claim_series(&pvd, &dir, &names, frames, &collection) {
            Ok(bytes) => return Ok(PublishedSeries { pvd, frames: frames.len(), bytes }),
            Err(SeriesClaim::Taken) => {}
            Err(SeriesClaim::Failed(why)) => return Err(why),
        }
    }
    Err(format!("No unused export name for `{}`", first.display()))
}

/// Why a default series could not claim its names.
enum SeriesClaim {
    /// A name was taken after the check: the series moves on to another stem.
    Taken,
    Failed(String),
}

/// Claim every frame, then the collection, exclusively. On any refusal, the names this call
/// claimed are removed again.
fn claim_series(pvd: &Path, dir: &Path, names: &[String], frames: &[String], collection: &str) -> Result<usize, SeriesClaim> {
    let mut claimed = Vec::with_capacity(names.len() + 1);
    match claim_all(pvd, dir, names, frames, collection, &mut claimed) {
        Ok(bytes) => Ok(bytes),
        Err((kind, why)) => {
            for path in &claimed {
                discard(path);
            }
            if kind == std::io::ErrorKind::AlreadyExists { Err(SeriesClaim::Taken) } else { Err(SeriesClaim::Failed(why)) }
        }
    }
}

fn claim_all(
    pvd: &Path,
    dir: &Path,
    names: &[String],
    frames: &[String],
    collection: &str,
    claimed: &mut Vec<PathBuf>,
) -> Result<usize, (std::io::ErrorKind, String)> {
    let mut total = 0;
    for (name, text) in names.iter().zip(frames) {
        claim(&dir.join(name), text.as_bytes(), claimed)?;
        total += text.len();
    }
    claim(pvd, collection.as_bytes(), claimed)?;
    Ok(total + collection.len())
}

/// Create `path` with `bytes` only if nothing has that name, and record it as claimed.
fn claim(path: &Path, bytes: &[u8], claimed: &mut Vec<PathBuf>) -> Result<(), (std::io::ErrorKind, String)> {
    safe_write::create_atomic(path, bytes).map_err(|e| (e.kind(), format!("write `{}`: {e}", path.display())))?;
    claimed.push(path.to_owned());
    Ok(())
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
}
