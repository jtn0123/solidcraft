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

use std::collections::BTreeMap;

use fx_fea_types::{FeaBodyKey, FeaStudy};
use serde::{Deserialize, Serialize};
use solidcraft_doc::{Document, Metadata, Model, ModelState};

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

/// Design metadata key holding the placement each single-body study was set up on. A
/// single-body study names its body by world name ([`FeaStudy::body`]); copies of one part share
/// their definition, so deleting the first copy hands its world name to the next one. The key
/// kept here lets such a study refuse to solve the other copy. Kept beside the study list (not in
/// it) so saved study lists keep their shape: a design without this key (an older design) binds by
/// name as before.
pub const SINGLE_BODY_KEYS_METADATA_KEY: &str = "com.jtn0123.fea.body-keys";

/// The placement a single-body study binds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SingleBodyBinding {
    /// The study's [`FeaStudy::body`] when it was bound. A study whose `body` differs (changed by
    /// a build that keeps no keys) is unbound and binds by name.
    pub body: String,
    pub key: FeaBodyKey,
}

/// Every single-body study's placement, by study id ([`SINGLE_BODY_KEYS_METADATA_KEY`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SingleBodyBindings {
    #[serde(default)]
    pub studies: BTreeMap<String, SingleBodyBinding>,
}

impl SingleBodyBindings {
    /// The bindings a design's metadata keeps (none when absent or unreadable).
    #[must_use]
    pub fn from_metadata(metadata: &Metadata) -> Self {
        metadata.get(SINGLE_BODY_KEYS_METADATA_KEY).and_then(|raw| serde_json::from_value(raw.clone()).ok()).unwrap_or_default()
    }

    /// The placement single-body `study` is bound to, if it has one.
    #[must_use]
    pub fn key_for(&self, study: &FeaStudy) -> Option<&FeaBodyKey> {
        if study.is_multibody() {
            return None;
        }
        self.studies.get(&study.id).filter(|b| b.body == study.body).map(|b| &b.key)
    }
}

/// The current world name of single-body `study`'s body: its bound placement when it has one
/// (`None` when that placement is gone), else its `body` name (an older study).
#[must_use]
pub fn single_body_world_name(doc: &Document, model: &ModelState, study: &FeaStudy) -> Option<String> {
    match SingleBodyBindings::from_metadata(&doc.metadata).key_for(study) {
        Some(key) => resolve_body_key(doc, model, key),
        None => Some(study.body.clone()),
    }
}

/// The live body single-body `study` analyses among `live`: its bound placement when it has one,
/// else the body its `body` names.
#[must_use]
pub fn single_body_entry<'a>(doc: &Document, live: &'a [LiveBodyEntry], study: &FeaStudy) -> Option<&'a LiveBodyEntry> {
    match SingleBodyBindings::from_metadata(&doc.metadata).key_for(study) {
        Some(key) => live.iter().find(|e| e.key == *key),
        None => live.iter().find(|e| e.world_name == study.body),
    }
}

/// The current world name of single-body `study`'s body in a serialized design (off the window
/// thread). `Ok(Err(missing))` when its bound placement is gone: the study must not solve another
/// copy that took its name.
///
/// # Errors
/// The design JSON does not parse.
pub fn resolve_single_body_from_json(doc_json: &str, study: &FeaStudy) -> Result<Result<String, MissingBody>, String> {
    let doc = Document::from_json(doc_json).map_err(|e| format!("reading the design: {e}"))?;
    let Some(key) = SingleBodyBindings::from_metadata(&doc.metadata).key_for(study).cloned() else {
        return Ok(Ok(study.body.clone()));
    };
    let mut model = Model::new();
    model.evaluate(&doc);
    let live = list_live_bodies(&doc, &model.state());
    Ok(resolve_in(&live, &key).ok_or(MissingBody { index: 0, label: study.body.clone(), key }))
}
