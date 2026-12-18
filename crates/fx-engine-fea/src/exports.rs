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
}
