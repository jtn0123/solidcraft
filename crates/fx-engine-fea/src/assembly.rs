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

use fx_fea_types::{FeaBodyKey, FeaStudy, FeaStudyBody, WireAnalysisType, WireFaceRef, WireLoad};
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
    /// Where the design does have a body of this definition (never bound to in its place).
    pub elsewhere: Vec<Vec<u64>>,
}

impl MissingBody {
    /// A message naming the missing body and the instance it was, and any other placement of it.
    #[must_use]
    pub fn describe(&self) -> String {
        let named = if self.key.occurrence_path.is_empty() {
            format!("body `{}` no longer exists", self.label)
        } else {
            format!("body `{}` (instance path {}) no longer exists", self.label, path_label(&self.key.occurrence_path))
        };
        if self.elsewhere.is_empty() {
            return named;
        }
        let paths: Vec<String> = self.elsewhere.iter().map(|path| path_label(path)).collect();
        format!("{named} there (the design has `{}` at instance path {})", self.key.definition, paths.join(" and "))
    }
}

/// An occurrence path as messages show it.
fn path_label(path: &[u64]) -> String {
    if path.is_empty() { "[] (the design itself)".into() } else { path.iter().map(u64::to_string).collect::<Vec<_>>().join("/") }
}

/// The placements in `live` of the body definition `key` names.
fn placements(live: &[LiveBodyEntry], key: &FeaBodyKey) -> Vec<Vec<u64>> {
    live.iter().filter(|e| e.key.definition == key.definition).map(|e| e.key.occurrence_path.clone()).collect()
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
            None => missing.push(MissingBody {
                index,
                label: study_body_label(study, index),
                key: body.key.clone(),
                elsewhere: placements(live, &body.key),
            }),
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
    Ok(resolve_in(&live, &key).ok_or_else(|| MissingBody { index: 0, label: study.body.clone(), elsewhere: placements(&live, &key), key }))
}

/// What removing or replacing a multi-body study's bodies leaves of it ([`without_body`],
/// [`with_bodies`]).
#[derive(Debug, Clone, PartialEq)]
pub struct BodyRemoval {
    /// The study with its new bodies.
    pub study: FeaStudy,
    /// What went with a removed body because it was bound only there, described for a notice
    /// (`heat generation `Coil``, `support `Fixed 1``, ...), in study order.
    pub dropped: Vec<String>,
}

impl BodyRemoval {
    /// The notice of what went with body `label`, if anything did.
    #[must_use]
    pub fn notice(&self, label: &str) -> Option<String> {
        (!self.dropped.is_empty()).then(|| format!("Removing `{label}` also removed what was only on it: {}.", self.dropped.join(", ")))
    }
}

/// A multi-face load that lost one or more faces when bodies left the study while still keeping
/// at least one surviving face on another body (its remaining load value now acts solely on the
/// surviving faces).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedLoad {
    /// The load's name.
    pub name: String,
    /// Removed faces formatted with their former body label (e.g. `"BarB :: F2:+x"`).
    pub removed_faces: Vec<String>,
    /// Surviving faces formatted with their body label (e.g. `"BarA :: F1:+x"`), also when the
    /// study collapses to a single body.
    pub surviving_faces: Vec<String>,
    /// Whether the load specifies a total force/moment distributed across all its faces (so
    /// removing faces concentrates the full total onto the surviving faces), versus a per-area
    /// intensity (pressure, heat flux, convection).
    pub total_load: bool,
    /// Human-readable description of the load value remaining on the surviving faces.
    pub remaining_load: String,
}

impl TrimmedLoad {
    /// A warning naming the load, the removed faces, and the load value now acting solely on the
    /// surviving faces.
    #[must_use]
    pub fn warning(&self) -> String {
        let removed = self.removed_faces.join(", ");
        let surviving = self.surviving_faces.join(", ");
        if self.total_load {
            format!(
                "load `{}` lost face(s) {removed} when bodies left the study; its full {} now acts solely on surviving face(s) {surviving}",
                self.name, self.remaining_load
            )
        } else {
            format!(
                "load `{}` lost face(s) {removed} when bodies left the study; its {} now acts only on surviving face(s) {surviving}",
                self.name, self.remaining_load
            )
        }
    }
}

/// What kind of face-bound item a [`TrimmedItem`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimmedItemKind {
    /// A structural support (fixed, displacement, frictionless, symmetry, cylindrical).
    Support,
    /// A prescribed temperature.
    Temperature,
    /// A local mesh refinement.
    Refinement,
}

/// A support, prescribed temperature or local mesh refinement that lost one or more faces when
/// bodies left the study while still keeping at least one face on another body (A4). One that
/// lost every face is not trimmed but dropped (see [`BodyRemovalReport::dropped`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedItem {
    pub kind: TrimmedItemKind,
    /// The item's name.
    pub name: String,
    /// Removed faces formatted with their former body label (e.g. `"BarB :: F1:-x"`).
    pub removed_faces: Vec<String>,
    /// Surviving faces formatted with their body label (e.g. `"BarA :: F1:-x"`), also when the
    /// study collapses to a single body.
    pub surviving_faces: Vec<String>,
}

impl TrimmedItem {
    /// A warning naming the item, the removed faces and the faces it now applies to. It starts
    /// with the item's kind (`support`, `temperature`, `refinement`), like the `dropped` entries.
    #[must_use]
    pub fn warning(&self) -> String {
        let removed = self.removed_faces.join(", ");
        let surviving = self.surviving_faces.join(", ");
        let (what, now) = match self.kind {
            TrimmedItemKind::Support => ("support", "it now holds only"),
            TrimmedItemKind::Temperature => ("temperature", "it now sets the temperature only on"),
            TrimmedItemKind::Refinement => ("refinement", "it now refines only"),
        };
        format!("{what} `{}` lost face(s) {removed} when bodies left the study; {now} {surviving}", self.name)
    }
}

/// Full result of removing or replacing a multi-body study's bodies ([`without_body_report`],
/// [`with_bodies_report`]), including shared loads, supports, temperatures and refinements that
/// lost some of their faces.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyRemovalReport {
    /// The study with its new bodies.
    pub study: FeaStudy,
    /// What went with a removed body because it was bound only there, in study order.
    pub dropped: Vec<String>,
    /// Multi-face loads that survived with fewer faces after bodies left the study.
    pub trimmed_loads: Vec<TrimmedLoad>,
    /// Supports, temperatures and local mesh refinements that survived with fewer faces after
    /// bodies left the study, in study order (constraints first, then refinements).
    pub trimmed_items: Vec<TrimmedItem>,
}

impl BodyRemovalReport {
    /// The notice of what went with or changed when body `label` was removed, if anything did.
    #[must_use]
    pub fn notice(&self, label: &str) -> Option<String> {
        let mut parts = Vec::new();
        if !self.dropped.is_empty() {
            parts.push(format!("Removing `{label}` also removed what was only on it: {}.", self.dropped.join(", ")));
        }
        for trimmed in &self.trimmed_loads {
            parts.push(format!("{}.", trimmed.warning()));
        }
        for trimmed in &self.trimmed_items {
            parts.push(format!("{}.", trimmed.warning()));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    let v = if v == 0.0 { 0.0 } else { v };
    format!("{v}")
}

fn fmt_vec3(v: &[f64; 3]) -> String {
    format!("({}, {}, {})", fmt_num(v[0]), fmt_num(v[1]), fmt_num(v[2]))
}

fn vec3_mag(v: &[f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn format_remaining_load(load: &WireLoad) -> (bool, String) {
    match load {
        WireLoad::ForceOnFaces { force_n, .. } => (true, format!("total force {} N ({} N)", fmt_vec3(force_n), fmt_num(vec3_mag(force_n)))),
        WireLoad::RemoteLoad { force_n, moment_n_m, .. } => {
            let has_force = force_n.iter().any(|c| *c != 0.0);
            let has_moment = moment_n_m.iter().any(|c| *c != 0.0);
            let desc = match (has_force, has_moment) {
                (true, true) => format!("total remote load force {} N, moment {} N·m", fmt_vec3(force_n), fmt_vec3(moment_n_m)),
                (true, false) => format!("total remote force {} N ({} N)", fmt_vec3(force_n), fmt_num(vec3_mag(force_n))),
                (false, _) => format!("total remote moment {} N·m ({} N·m)", fmt_vec3(moment_n_m), fmt_num(vec3_mag(moment_n_m))),
            };
            (true, desc)
        }
        WireLoad::BearingLoad { force_n, .. } => (true, format!("total bearing force {} N ({} N)", fmt_vec3(force_n), fmt_num(vec3_mag(force_n)))),
        WireLoad::Pressure { pressure_pa, .. } => (false, format!("pressure {} Pa", fmt_num(*pressure_pa))),
        WireLoad::HeatFlux { flux_w_m2, .. } => (false, format!("heat flux {} W/m²", fmt_num(*flux_w_m2))),
        WireLoad::Convection { film_w_m2_k, ambient_temp_c, .. } => {
            (false, format!("convection {} W/(m²·K) at {} °C", fmt_num(*film_w_m2_k), fmt_num(*ambient_temp_c)))
        }
        WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } | WireLoad::HeatGeneration { .. } => (false, String::new()),
    }
}

/// `study` without its body `index`: references to it go, later bodies' references shift down
/// (face references and body-only heat generation alike), and what was bound only to the removed
/// body is dropped and listed (see [`with_bodies`]). An `index` past the bodies changes nothing.
#[must_use]
pub fn without_body(study: &FeaStudy, index: usize) -> BodyRemoval {
    let report = without_body_report(study, index);
    BodyRemoval { study: report.study, dropped: report.dropped }
}

/// [`without_body`], also reporting any shared multi-face loads, supports, temperatures and
/// refinements that lost faces when body `index` left the study.
#[must_use]
pub fn without_body_report(study: &FeaStudy, index: usize) -> BodyRemovalReport {
    if index >= study.bodies.len() {
        return BodyRemovalReport { study: study.clone(), dropped: Vec::new(), trimmed_loads: Vec::new(), trimmed_items: Vec::new() };
    }
    let mut bodies = study.bodies.clone();
    bodies.remove(index);
    with_bodies_report(study, bodies)
}

/// `study` with `bodies` in place of its own, everything bound to a body following it by stable
/// key: face references, body-only heat generation, ties, contact pairs and airflow openings take
/// the body's new index, and what was bound only to a body that is gone is dropped and listed
/// (supports, loads, heat sources, refinements, ties, contact pairs, airflow openings). Plain face
/// names are on the first body: when it moves they become references to it, and when it goes they
/// go too. Heat generation in every body stays. A single-body study (no bodies yet) keeps its
/// items as they are, and an empty `bodies` collapses onto the first body, carrying over its
/// material, shell and mesh overrides and normalizing its face references to plain face names.
#[must_use]
pub fn with_bodies(study: &FeaStudy, bodies: Vec<FeaStudyBody>) -> BodyRemoval {
    let report = with_bodies_report(study, bodies);
    BodyRemoval { study: report.study, dropped: report.dropped }
}

/// [`with_bodies`], also reporting any shared multi-face loads, supports, temperatures and
/// refinements that lost faces when bodies left the study.
#[must_use]
pub fn with_bodies_report(study: &FeaStudy, bodies: Vec<FeaStudyBody>) -> BodyRemovalReport {
    with_bodies_report_for(study, bodies, None, None)
}

/// [`with_bodies_report`] with explicit placement context for single-body expansion and named
/// multi-body collapse:
/// - when `study` is single-body (`study.bodies.is_empty()`) and `bodies` is non-empty,
///   `single_body_key` locates where the original single body lands in `bodies` so its face-bound
///   constraints, loads, mesh refinements, airflow ports and shell idealization follow it by key
///   (or are dropped if that body left the study);
/// - when `study` is multi-body and `bodies` is empty, `collapse_index` chooses which body in
///   `study.bodies` is retained (defaulting to `0`), transferring its material, shell, mesh and
///   items onto the collapsed single-body study.
#[must_use]
pub fn with_bodies_report_for(
    study: &FeaStudy,
    bodies: Vec<FeaStudyBody>,
    single_body_key: Option<&FeaBodyKey>,
    collapse_index: Option<usize>,
) -> BodyRemovalReport {
    let expanding_single = study.bodies.is_empty() && !bodies.is_empty();
    let collapsing = !study.bodies.is_empty() && bodies.is_empty();
    if study.bodies.is_empty() && bodies.is_empty() {
        return BodyRemovalReport { study: study.clone(), dropped: Vec::new(), trimmed_loads: Vec::new(), trimmed_items: Vec::new() };
    }
    let retain_idx = collapse_index.filter(|&i| i < study.bodies.len()).unwrap_or(0);
    // The body a collapse keeps, named before `bodies` is cleared below, so surviving faces read
    // `BarA :: F1:+x` like they do when bodies stay.
    let collapsed_to = collapsing.then(|| study_body_label(study, retain_idx));
    // Map each old body index to its new index (`None` when that body left the study).
    // For single-body expansion, treat the original single body as virtual index 0.
    let map: Vec<Option<u32>> = if expanding_single {
        let target = match single_body_key {
            Some(key) => bodies.iter().position(|n| n.key == *key).and_then(|i| u32::try_from(i).ok()),
            None => {
                let trimmed = study.body.trim();
                let mut matches = bodies.iter().enumerate().filter(|(_, b)| {
                    let label = if b.label.trim().is_empty() { b.key.definition.as_str() } else { b.label.trim() };
                    label == trimmed
                });
                match (matches.next(), matches.next()) {
                    (Some((idx, _)), None) => u32::try_from(idx).ok(),
                    _ => None,
                }
            }
        };
        vec![target]
    } else {
        study
            .bodies
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if collapsing {
                    (i == retain_idx).then_some(0)
                } else {
                    bodies.iter().position(|n| n.key == b.key).and_then(|idx| u32::try_from(idx).ok())
                }
            })
            .collect()
    };
    let mut next = study.clone();
    let mut dropped = Vec::new();
    // Transfer the retained body's effective material, shell and mesh overrides onto study-level
    // fields BEFORE clearing `bodies` so collapsing a 2-body assembly or a 1-element `bodies` list
    // to single-body preserves the exact physical model.
    if let Some(retained) = collapsing.then(|| study.bodies.get(retain_idx)).flatten() {
        next.use_cad_material = retained.use_cad_material;
        if let Some(material) = &retained.material {
            next.material = material.clone();
        }
        if let Some(body_mesh) = &retained.mesh {
            let local_sizes = std::mem::take(&mut next.mesh.local_sizes);
            next.mesh = body_mesh.clone();
            next.mesh.local_sizes = local_sizes;
        }
        next.shell = retained.shell.clone().or_else(|| next.shell.clone());
        next.body = if retained.label.trim().is_empty() { retained.key.definition.clone() } else { retained.label.trim().to_owned() };
    }
    next.bodies = bodies;
    if expanding_single && let Some(shell) = next.shell.take() {
        if let Some(slot) = map.first().copied().flatten().and_then(|b| usize::try_from(b).ok()).and_then(|i| next.bodies.get_mut(i)) {
            if slot.shell.is_none() {
                slot.shell = Some(shell);
            }
        } else {
            dropped.push("shell idealization".to_owned());
        }
    }
    if !collapsing && !expanding_single && map.iter().enumerate().all(|(i, m)| u32::try_from(i).ok() == *m) {
        if let Some(first) = next.bodies.first() {
            next.body = if first.label.trim().is_empty() { first.key.definition.clone() } else { first.label.trim().to_owned() };
        }
        return BodyRemovalReport { study: next, dropped, trimmed_loads: Vec::new(), trimmed_items: Vec::new() };
    }
    let next_labels: Vec<String> = (0..next.bodies.len()).map(|i| study_body_label(&next, i)).collect();
    let mut trimmed_loads = Vec::new();
    let mut trimmed_items = Vec::new();
    let to = |body: u32| usize::try_from(body).ok().and_then(|i| map.get(i).copied().flatten());
    let remap = |refs: &mut Vec<WireFaceRef>| {
        refs.retain_mut(|r| match to(r.body) {
            Some(b) => {
                r.body = b;
                true
            }
            None => false,
        });
    };
    // An item bound only by names is on the first body: it follows that body.
    let first = to(0);
    let keep = |names: &mut Vec<String>, refs: &mut Vec<WireFaceRef>| -> bool {
        if refs.is_empty() {
            return match first {
                _ if names.is_empty() => true,
                Some(0) => true,
                Some(b) => {
                    if !collapsing {
                        refs.extend(names.iter().map(|face| WireFaceRef { body: b, face: face.clone() }));
                    }
                    true
                }
                None => false,
            };
        }
        remap(refs);
        names.clear();
        names.extend(refs.iter().map(|r| r.face.clone()));
        let kept = !refs.is_empty();
        if collapsing {
            refs.clear();
        }
        kept
    };
    // The faces an item kept (`names`/`refs` after `keep`) lost of `before`: the removed faces
    // with their former body label and the surviving ones with their new label (the retained
    // body's on a collapse), or `None` when no face went.
    let trim = |before: &[WireFaceRef], names: &[String], refs: &[WireFaceRef]| -> Option<(Vec<String>, Vec<String>)> {
        let removed_faces: Vec<String> = before
            .iter()
            .filter(|r| to(r.body).is_none())
            .map(|r| {
                let label = usize::try_from(r.body).ok().map_or_else(|| format!("body #{}", r.body), |i| study_body_label(study, i));
                format!("{label} :: {}", r.face)
            })
            .collect();
        if removed_faces.is_empty() {
            return None;
        }
        let surviving_faces: Vec<String> = if let Some(label) = &collapsed_to {
            names.iter().map(|face| format!("{label} :: {face}")).collect()
        } else {
            refs.iter()
                .map(|r| {
                    let label = usize::try_from(r.body).ok().and_then(|i| next_labels.get(i)).cloned().unwrap_or_else(|| format!("body #{}", r.body));
                    format!("{label} :: {}", r.face)
                })
                .collect()
        };
        Some((removed_faces, surviving_faces))
    };
    next.constraints.retain_mut(|c| {
        let before = c.resolved_face_refs();
        let (kind, what) = if c.is_thermal() { (TrimmedItemKind::Temperature, "temperature") } else { (TrimmedItemKind::Support, "support") };
        let name = c.name().to_owned();
        let (names, refs) = c.faces_mut();
        let kept = keep(names, refs);
        if !kept {
            dropped.push(format!("{what} `{name}`"));
        } else if let Some((removed_faces, surviving_faces)) = trim(&before, names, refs) {
            trimmed_items.push(TrimmedItem { kind, name, removed_faces, surviving_faces });
        }
        kept
    });
    next.loads.retain_mut(|l| {
        let kept = match &mut *l {
            // Heat in one body follows that body's index; heat in every body (`None`) stays.
            WireLoad::HeatGeneration { body, .. } => match *body {
                Some(b) => match to(b) {
                    Some(n) => {
                        *body = (!collapsing).then_some(n);
                        true
                    }
                    None => false,
                },
                None => true,
            },
            other => {
                let before_refs = if other.faces_mut().is_some() { other.resolved_face_refs() } else { Vec::new() };
                let (total_load, remaining_load) = format_remaining_load(other);
                let load_name = other.name().to_owned();
                match other.faces_mut() {
                    Some((names, refs)) => {
                        let kept = keep(names, refs);
                        if kept && let Some((removed_faces, surviving_faces)) = trim(&before_refs, names, refs) {
                            trimmed_loads.push(TrimmedLoad { name: load_name, removed_faces, surviving_faces, total_load, remaining_load });
                        }
                        kept
                    }
                    None => true,
                }
            }
        };
        if !kept {
            let what = if matches!(l, WireLoad::HeatGeneration { .. }) { "heat generation" } else { "load" };
            dropped.push(format!("{what} `{}`", l.name()));
        }
        kept
    });
    next.mesh.local_sizes.retain_mut(|l| {
        let before = l.resolved_face_refs();
        let kept = keep(&mut l.face_names, &mut l.face_refs);
        if !kept {
            dropped.push(format!("refinement `{}`", l.name));
        } else if let Some((removed_faces, surviving_faces)) = trim(&before, &l.face_names, &l.face_refs) {
            trimmed_items.push(TrimmedItem { kind: TrimmedItemKind::Refinement, name: l.name.clone(), removed_faces, surviving_faces });
        }
        kept
    });
    let two_bodies = next.bodies.len() >= 2;
    next.ties.retain_mut(|tie| {
        remap(&mut tie.main);
        remap(&mut tie.secondary);
        let kept = two_bodies
            && !tie.main.is_empty()
            && !tie.secondary.is_empty()
            && tie.main.iter().all(|m| tie.secondary.iter().all(|s| s.body != m.body));
        if !kept {
            dropped.push(format!("tie `{}`", tie.name));
        }
        kept
    });
    next.contacts.retain_mut(|c| {
        remap(&mut c.main);
        remap(&mut c.secondary);
        // Contact pairs need two bodies.
        let kept = two_bodies && !c.main.is_empty() && !c.secondary.is_empty() && c.main.iter().all(|m| c.secondary.iter().all(|s| s.body != m.body));
        if !kept {
            dropped.push(format!("contact pair `{}`", c.name));
        }
        kept
    });
    if let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, inlet_face_refs, outlet_face_refs, .. } = &mut next.analysis {
        for (names, refs, what) in [(inlet_faces, inlet_face_refs, "inlet"), (outlet_faces, outlet_face_refs, "outlet")] {
            if (!names.is_empty() || !refs.is_empty()) && !keep(names, refs) {
                names.clear();
                refs.clear();
                dropped.push(format!("the airflow {what} faces"));
            }
        }
    }
    crate::prune_preload_loads(&mut next);
    if let Some(first) = next.bodies.first() {
        next.body = if first.label.trim().is_empty() { first.key.definition.clone() } else { first.label.trim().to_owned() };
    }
    BodyRemovalReport { study: next, dropped, trimmed_loads, trimmed_items }
}
