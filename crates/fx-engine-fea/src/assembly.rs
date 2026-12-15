//! Stable body keys for multi-body (assembly) studies.
//!
//! A study binds each participating body by [`FeaBodyKey`]: the body's definition name in its
//! component plus the chain of stable `Occurrence.id` values that places it. World names
//! ("Block", "Block (Part:2)") follow instance order and component names, so they shift when an
//! instance is deleted, reordered or renamed; the key does not. Resolution is strict: a key
//! matches only the placement with the same definition and occurrence path, and never falls
//! back to a world name, so a deleted instance is reported missing instead of silently binding
//! to another instance of the same part.
//!
//! The model state passed in is the session's (unplaced) model state, as
//! `Document::body_frames_with_source` takes it.

use fx_fea_types::{FeaBodyKey, FeaStudy};
use solidcraft_doc::{Document, Model, ModelState};

/// One body the world shows: its stable key and its current world name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveBodyEntry {
    pub key: FeaBodyKey,
    pub world_name: String,
}

/// Every body the world shows, in world order, with its stable key. Bodies of a plain
/// (non-assembly) part have an empty occurrence path and their own name as definition.
#[must_use]
pub fn list_live_bodies(doc: &Document, model: &ModelState) -> Vec<LiveBodyEntry> {
    doc.body_frames_with_source(model)
        .into_iter()
        .map(|(world_name, definition, _component, occurrence_path, _frame)| LiveBodyEntry {
            key: FeaBodyKey { definition, occurrence_path },
            world_name,
        })
        .collect()
}

/// The current world name of the body `key` names, matched strictly on its definition and
/// occurrence path (`None` when that placement no longer exists).
#[must_use]
pub fn resolve_body_key(doc: &Document, model: &ModelState, key: &FeaBodyKey) -> Option<String> {
    resolve_in(&list_live_bodies(doc, model), key)
}

/// The stable key of the body the world shows as `world_name` (a picked face's body).
#[must_use]
pub fn key_for_world_name(doc: &Document, model: &ModelState, world_name: &str) -> Option<FeaBodyKey> {
    list_live_bodies(doc, model).into_iter().find(|e| e.world_name == world_name).map(|e| e.key)
}

/// [`resolve_body_key`] over an already listed world.
#[must_use]
pub fn resolve_in(live: &[LiveBodyEntry], key: &FeaBodyKey) -> Option<String> {
    live.iter().find(|e| e.key == *key).map(|e| e.world_name.clone())
}

/// A study body whose key no longer resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingBody {
    /// Index into [`FeaStudy::bodies`].
    pub index: usize,
    /// Its stored label (or definition when it has none), for messages.
    pub label: String,
    pub key: FeaBodyKey,
}

impl MissingBody {
    /// A message naming the missing body and the instance it was.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.key.occurrence_path.is_empty() {
            format!("body `{}` no longer exists", self.label)
        } else {
            let path: Vec<String> = self.key.occurrence_path.iter().map(u64::to_string).collect();
            format!("body `{}` (instance path {}) no longer exists", self.label, path.join("/"))
        }
    }
}

/// The label a study body is shown with: its stored label, else its definition name.
#[must_use]
pub fn study_body_label(study: &FeaStudy, index: usize) -> String {
    study
        .bodies
        .get(index)
        .map_or_else(|| format!("body #{index}"), |b| if b.label.trim().is_empty() { b.key.definition.clone() } else { b.label.clone() })
}

/// The current world name of every body of a multi-body `study`, in [`FeaStudy::bodies`] order,
/// or every body whose key no longer resolves.
///
/// # Errors
/// The bodies that are gone (all of them, not just the first).
pub fn resolve_study_bodies(live: &[LiveBodyEntry], study: &FeaStudy) -> Result<Vec<String>, Vec<MissingBody>> {
    let mut names = Vec::with_capacity(study.bodies.len());
    let mut missing = Vec::new();
    for (index, body) in study.bodies.iter().enumerate() {
        match resolve_in(live, &body.key) {
            Some(name) => names.push(name),
            None => missing.push(MissingBody { index, label: study_body_label(study, index), key: body.key.clone() }),
        }
    }
    if missing.is_empty() { Ok(names) } else { Err(missing) }
}

/// Every live body of a serialized design (off the window thread: it evaluates the design).
///
/// # Errors
/// The design JSON does not parse.
pub fn list_live_bodies_from_json(doc_json: &str) -> Result<Vec<LiveBodyEntry>, String> {
    let doc = Document::from_json(doc_json).map_err(|e| format!("reading the design: {e}"))?;
    let mut model = Model::new();
    model.evaluate(&doc);
    let state = model.state();
    Ok(list_live_bodies(&doc, &state))
}
