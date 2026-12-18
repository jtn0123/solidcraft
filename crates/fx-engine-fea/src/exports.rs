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

/// Remove an earlier file at `path` if there is one. The browser build keeps no folder to remove from.
fn remove_earlier(path: &Path) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("remove the earlier `{}`: {e}", path.display())),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Ok(())
    }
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
/// explicit single file does). The collection already at that path is removed first, since its
/// frames are about to change, so no collection points at frames that changed. A failed explicit
/// series leaves no collection and removes the frame files this call wrote. Frame files of an
/// earlier, longer series beyond this one's count are not listed by the new collection and stay.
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

/// The explicit series: checks first, then the earlier collection goes, then each frame (replacing
/// any earlier file of its name), then the collection last. A failure removes what this call wrote.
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
    remove_earlier(&pvd)?;

    let mut written = Vec::with_capacity(paths.len());
    match write_explicit(&pvd, &paths, frames, &collection, &mut written) {
        Ok(bytes) => Ok(PublishedSeries { pvd, frames: frames.len(), bytes }),
        Err(why) => {
            for path in written.iter().chain(std::iter::once(&pvd)) {
                discard(path);
            }
            Err(why)
        }
    }
}

/// Write each frame to its path (pushed to `written` before the next), then the collection.
fn write_explicit(pvd: &Path, paths: &[PathBuf], frames: &[String], collection: &str, written: &mut Vec<PathBuf>) -> Result<usize, String> {
    let mut total = 0;
    for (path, text) in paths.iter().zip(frames) {
        publish(None, Some(path.as_path()), "", "", "", text.as_bytes())?;
        written.push(path.clone());
        total += text.len();
    }
    publish(None, Some(pvd), "", "", "", collection.as_bytes())?;
    Ok(total + collection.len())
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

    #[cfg(unix)]
    #[test]
    fn a_failed_explicit_series_leaves_no_collection_and_no_frame_it_wrote() {
        let dir = std::env::temp_dir().join(format!("fx-publication-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let frames: Vec<String> = (0..3).map(|k| format!("<frame {k}/>")).collect();
        let steps = [0.0, 0.5, 1.0];
        // An earlier collection at the path, and a dangling link where frame 1 would go: frame 0 is
        // written, frame 1 cannot be, and the series must leave neither frame 0 nor a collection.
        let pvd = dir.join("bad.pvd");
        std::fs::write(&pvd, b"earlier collection").unwrap();
        std::os::unix::fs::symlink(dir.join("missing").join("target.vtu"), dir.join("bad_0001.vtu")).unwrap();

        let err = publish_series(None, Some(&pvd), "s", "h", &frames, &steps).unwrap_err();
        assert!(err.contains("bad_0001.vtu"), "{err}");
        assert!(!pvd.exists(), "no collection pointing at changed frames");
        assert!(!dir.join("bad_0000.vtu").exists(), "the frame written before the failure is removed");
        let _ = std::fs::remove_dir_all(dir);
    }
}
