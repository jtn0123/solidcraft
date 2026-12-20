//! The chord tolerance each cached solve read its study's geometry with, kept beside the result
//! cache (`solve-tolerances.json`) so exports and reports find that solve again after a restart.
//!
//! The tolerance keys a result (it changes the geometry the worker meshes) but is not part of the
//! stored study. This record is only a hint: a reader checks that the study, read with the
//! recorded tolerance, still keys the recorded solve and that the solve is still cached before
//! using it. A missing, unreadable or damaged record reads as empty.

use serde::{Deserialize, Serialize};
use solidcraft_exchange::Tolerance;
use std::path::{Path, PathBuf};

/// The record's file name in the cache root.
const FILE_NAME: &str = "solve-tolerances.json";
/// How many solves are remembered; the oldest go first.
const MAX_ENTRIES: usize = 512;
/// The longest study id or solve hash kept (longer ones are not recorded).
const MAX_KEY_LEN: usize = 256;

/// One remembered solve: which study, which result, and the tolerance it was read with (one of
/// the two forms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    solve_hash: String,
    study_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    absolute_mm: Option<f64>,
    /// `true` for mesh-convergence refinement levels (Coarse / Medium / Fine) or pinned solves
    /// remembered only so explicit `solve_hash` pins recover their chord tolerance after a
    /// restart without displacing the study's last requested base solve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    refinement: bool,
}

impl Entry {
    fn tolerance(&self) -> Option<Tolerance> {
        match (self.relative, self.absolute_mm) {
            (Some(rel), None) if rel.is_finite() && rel > 0.0 => Some(Tolerance::Relative(rel)),
            (None, Some(mm)) if mm.is_finite() && mm > 0.0 => Some(Tolerance::Absolute(mm)),
            _ => None,
        }
    }
}

/// Serialises read-modify-write of the record within this process.
static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn record_path(cache_dir: Option<&str>) -> Option<PathBuf> {
    crate::worker::resolve_cache_root(cache_dir).ok().map(|root| root.join(FILE_NAME))
}

fn read_entries(path: &Path) -> Vec<Entry> {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Vec<Entry>>(&bytes).ok()).unwrap_or_default()
}

fn record_inner(cache_dir: Option<&str>, study_id: &str, solve_hash: &str, tolerance: Tolerance, refinement: bool) {
    let (relative, absolute_mm) = match tolerance {
        Tolerance::Relative(rel) => (Some(rel), None),
        Tolerance::Absolute(mm) => (None, Some(mm)),
        _ => return,
    };
    if study_id.len() > MAX_KEY_LEN || solve_hash.is_empty() || solve_hash.len() > MAX_KEY_LEN {
        return;
    }
    let Some(path) = record_path(cache_dir) else { return };
    let _guard = WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut entries = read_entries(&path);
    entries.retain(|e| !(e.study_id == study_id && e.solve_hash == solve_hash && e.refinement == refinement));
    entries.push(Entry { solve_hash: solve_hash.to_owned(), study_id: study_id.to_owned(), relative, absolute_mm, refinement });
    while entries.len() > MAX_ENTRIES {
        if let Some(idx) = entries.iter().position(|e| e.refinement) {
            entries.remove(idx);
        } else {
            entries.remove(0);
        }
    }
    let Ok(json) = serde_json::to_vec(&entries) else { return };
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    // Written beside and renamed over, so a reader never sees half a record.
    let tmp = dir.join(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Remember that study `study_id` solved to `solve_hash` reading its geometry with `tolerance`.
/// Best effort: a cache folder that cannot be written only loses the hint.
///
/// Keyed by `(study_id, solve_hash)` so two studies sharing one cached `solve_hash`, or two
/// designs sharing one `study_id`, keep separate associations instead of evicting one another.
pub fn record(cache_dir: Option<&str>, study_id: &str, solve_hash: &str, tolerance: Tolerance) {
    record_inner(cache_dir, study_id, solve_hash, tolerance, false);
}

/// Remember a convergence refinement level (Coarse / Medium / Fine) or pinned solve so an
/// explicit `solve_hash` pin recovers its tolerance after a restart without displacing the
/// study's last requested base solve.
pub fn record_refinement(cache_dir: Option<&str>, study_id: &str, solve_hash: &str, tolerance: Tolerance) {
    record_inner(cache_dir, study_id, solve_hash, tolerance, true);
}

/// The tolerance solve `solve_hash` was recorded with (base solves and refinement levels alike).
#[must_use]
pub fn for_solve(cache_dir: Option<&str>, solve_hash: &str) -> Option<Tolerance> {
    let path = record_path(cache_dir)?;
    read_entries(&path).iter().rev().find(|e| e.solve_hash == solve_hash).and_then(Entry::tolerance)
}

/// The tolerance solve `solve_hash` was recorded with, preferring an entry recorded for
/// `study_id` before falling back to any study sharing that content-addressed `solve_hash`.
#[must_use]
pub fn for_solve_in_study(cache_dir: Option<&str>, study_id: &str, solve_hash: &str) -> Option<Tolerance> {
    let path = record_path(cache_dir)?;
    let entries = read_entries(&path);
    entries
        .iter()
        .rev()
        .find(|e| e.study_id == study_id && e.solve_hash == solve_hash)
        .and_then(Entry::tolerance)
        .or_else(|| entries.iter().rev().find(|e| e.solve_hash == solve_hash).and_then(Entry::tolerance))
}

/// Study `study_id`'s most recently recorded base solve: its tolerance and its hash. Study ids
/// repeat across designs, so the caller checks that the study still keys that solve. Refinement
/// history ([`record_refinement`]) never displaces this selection.
#[must_use]
pub fn latest_for_study(cache_dir: Option<&str>, study_id: &str) -> Option<(Tolerance, String)> {
    let path = record_path(cache_dir)?;
    read_entries(&path).iter().rev().find(|e| !e.refinement && e.study_id == study_id).and_then(|e| Some((e.tolerance()?, e.solve_hash.clone())))
}

/// Every remembered base `(tolerance, solve_hash)` recorded for `study_id`, most recent first.
/// Study ids repeat across designs and tolerances, so callers try candidates in order until one
/// matches a cached result. Refinement history ([`record_refinement`]) is kept separate.
#[must_use]
pub fn for_study(cache_dir: Option<&str>, study_id: &str) -> Vec<(Tolerance, String)> {
    let Some(path) = record_path(cache_dir) else { return Vec::new() };
    read_entries(&path)
        .iter()
        .rev()
        .filter(|e| !e.refinement && e.study_id == study_id)
        .filter_map(|e| Some((e.tolerance()?, e.solve_hash.clone())))
        .collect()
}

/// Up to `limit` distinct valid tolerances recorded for base solves anywhere in this cache, most
/// recent first.
#[must_use]
pub fn distinct_tolerances(cache_dir: Option<&str>, limit: usize) -> Vec<Tolerance> {
    if limit == 0 {
        return Vec::new();
    }
    let Some(path) = record_path(cache_dir) else { return Vec::new() };
    let mut seen: Vec<(u8, u64)> = Vec::new();
    let mut out = Vec::new();
    for entry in read_entries(&path).iter().rev().filter(|e| !e.refinement) {
        let Some(tol) = entry.tolerance() else { continue };
        let key = match tol {
            Tolerance::Relative(rel) => (0, rel.to_bits()),
            Tolerance::Absolute(mm) => (1, mm.to_bits()),
            _ => continue,
        };
        if !seen.contains(&key) {
            seen.push(key);
            out.push(tol);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fx-solve-tol-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn solve_tolerances_round_trip_stay_bounded_and_ignore_damage() {
        let root = temp_root("rt");
        let cd = root.to_string_lossy().into_owned();
        let cd = Some(cd.as_str());
        assert_eq!(for_solve(cd, "aa"), None, "no record yet");
        assert_eq!(latest_for_study(cd, "s1"), None);

        record(cd, "s1", "aa", Tolerance::Relative(0.01));
        record(cd, "s1", "bb", Tolerance::Absolute(0.05));
        record(cd, "s2", "cc", Tolerance::Relative(0.002));
        assert_eq!(for_solve(cd, "aa"), Some(Tolerance::Relative(0.01)));
        assert_eq!(for_solve(cd, "bb"), Some(Tolerance::Absolute(0.05)));
        assert_eq!(latest_for_study(cd, "s1"), Some((Tolerance::Absolute(0.05), "bb".to_owned())), "the newest solve of the study");
        // Solving to the same result again moves it to the newest, with the new tolerance.
        record(cd, "s1", "aa", Tolerance::Relative(0.02));
        assert_eq!(latest_for_study(cd, "s1"), Some((Tolerance::Relative(0.02), "aa".to_owned())));

        // Hostile keys are not recorded; the record stays bounded, oldest first out.
        record(cd, &"x".repeat(MAX_KEY_LEN + 1), "dd", Tolerance::Relative(0.01));
        record(cd, "s3", "", Tolerance::Relative(0.01));
        assert_eq!(for_solve(cd, "dd"), None);
        for i in 0..MAX_ENTRIES {
            record(cd, "bulk", &format!("h{i}"), Tolerance::Relative(0.01));
        }
        let path = root.join(FILE_NAME);
        assert_eq!(read_entries(&path).len(), MAX_ENTRIES);
        assert_eq!(for_solve(cd, "cc"), None, "the oldest went first");
        assert_eq!(for_solve(cd, &format!("h{}", MAX_ENTRIES - 1)), Some(Tolerance::Relative(0.01)));

        // A damaged record, or an entry with no usable tolerance, reads as nothing.
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(for_solve(cd, "h1"), None);
        record(cd, "s6", "gg", Tolerance::Relative(0.01));
        assert_eq!(for_solve(cd, "gg"), Some(Tolerance::Relative(0.01)), "a damaged record is replaced");
        std::fs::write(&path, br#"[{"solve_hash":"ee","study_id":"s4","relative":-1.0},{"solve_hash":"ff","study_id":"s5"}]"#).unwrap();
        assert_eq!(for_solve(cd, "ee"), None);
        assert_eq!(latest_for_study(cd, "s5"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shared_hashes_and_shared_study_ids_keep_separate_associations() {
        let root = temp_root("a3-shared");
        let cd = root.to_string_lossy().into_owned();
        let cd = Some(cd.as_str());

        // exp1_cross_study: shaft_a and shaft_b share cached solve hash H1 at relative 0.01;
        // recording shaft_b must NOT evict shaft_a's association.
        record(cd, "shaft_a", "h1", Tolerance::Relative(0.01));
        record(cd, "shaft_b", "h1", Tolerance::Relative(0.01));
        assert_eq!(for_study(cd, "shaft_a"), vec![(Tolerance::Relative(0.01), "h1".to_owned())]);
        assert_eq!(for_study(cd, "shaft_b"), vec![(Tolerance::Relative(0.01), "h1".to_owned())]);
        assert_eq!(for_solve(cd, "h1"), Some(Tolerance::Relative(0.01)));

        // exp2a + exp2b: two designs share study_id "shaft" with different hashes and tolerances;
        // every association stays recoverable in most-recent-first order.
        record(cd, "shaft", "d1_001", Tolerance::Relative(0.01));
        record(cd, "shaft", "d2_default", Tolerance::Relative(0.002));
        record(cd, "shaft", "d2_nondefault", Tolerance::Relative(0.02));
        assert_eq!(
            for_study(cd, "shaft"),
            vec![
                (Tolerance::Relative(0.02), "d2_nondefault".to_owned()),
                (Tolerance::Relative(0.002), "d2_default".to_owned()),
                (Tolerance::Relative(0.01), "d1_001".to_owned()),
            ]
        );
        assert_eq!(distinct_tolerances(cd, 8), vec![Tolerance::Relative(0.02), Tolerance::Relative(0.002), Tolerance::Relative(0.01)]);
        assert_eq!(distinct_tolerances(cd, 2), vec![Tolerance::Relative(0.02), Tolerance::Relative(0.002)]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn e1_refinement_history_stays_separate_from_base_solves_and_supports_coarse_fine_pins() {
        let root = temp_root("e1-refinement");
        let cd = root.to_string_lossy().into_owned();
        let cd = Some(cd.as_str());

        // Base solve of `shaft` at relative 0.01.
        record(cd, "shaft", "base_01", Tolerance::Relative(0.01));
        // Convergence study at 0.002 records Coarse, Medium and Fine as refinement history.
        record_refinement(cd, "shaft", "coarse_002", Tolerance::Relative(0.002));
        record_refinement(cd, "shaft", "med_002", Tolerance::Relative(0.002));
        record_refinement(cd, "shaft", "fine_002", Tolerance::Relative(0.002));
        // Even recording a refinement entry with the same hash as the base solve keeps the base entry intact.
        record_refinement(cd, "shaft", "base_01", Tolerance::Relative(0.01));
        record_refinement(cd, "shaft", "coarse_01", Tolerance::Relative(0.01));
        record_refinement(cd, "shaft", "fine_01", Tolerance::Relative(0.01));

        // Base study selection still returns ONLY the base solve at 0.01.
        assert_eq!(latest_for_study(cd, "shaft"), Some((Tolerance::Relative(0.01), "base_01".to_owned())));
        assert_eq!(for_study(cd, "shaft"), vec![(Tolerance::Relative(0.01), "base_01".to_owned())]);
        assert_eq!(distinct_tolerances(cd, 8), vec![Tolerance::Relative(0.01)]);

        // Explicit pins recover every Coarse / Medium / Fine level at its exact tolerance.
        assert_eq!(for_solve_in_study(cd, "shaft", "coarse_002"), Some(Tolerance::Relative(0.002)));
        assert_eq!(for_solve_in_study(cd, "shaft", "med_002"), Some(Tolerance::Relative(0.002)));
        assert_eq!(for_solve_in_study(cd, "shaft", "fine_002"), Some(Tolerance::Relative(0.002)));
        assert_eq!(for_solve_in_study(cd, "shaft", "coarse_01"), Some(Tolerance::Relative(0.01)));
        assert_eq!(for_solve_in_study(cd, "shaft", "fine_01"), Some(Tolerance::Relative(0.01)));
        assert_eq!(for_solve(cd, "coarse_01"), Some(Tolerance::Relative(0.01)));

        // Heavy refinement history evicts older refinement entries before base solves.
        for i in 0..(MAX_ENTRIES + 16) {
            record_refinement(cd, "shaft", &format!("ref_{i}"), Tolerance::Relative(0.002));
        }
        assert_eq!(latest_for_study(cd, "shaft"), Some((Tolerance::Relative(0.01), "base_01".to_owned())));
        let _ = std::fs::remove_dir_all(&root);
    }
}
