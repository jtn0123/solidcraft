//! Which loads of a study stay constant while the others go through the fatigue load cycle.
//!
//! The solver finds the stress of the changing loads by a solve of their own; here the choice is checked against the
//! study and follows its loads when they are renamed or removed.

use std::collections::{BTreeMap, BTreeSet};

use fx_fea_types::{FeaBodyKey, FeaStudy, WireAnalysisType, WireConstraint, WireFaceRef, WireFatigueConstant, WireLoad};

use crate::assembly::LiveBodyEntry;

/// What makes the stress of a study, as the solver counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StressSource<'a> {
    /// A mechanical load, by name.
    Load(&'a str),
    /// The temperature change of a thermal stress study.
    Temperature,
    /// A support that moves its face, by name.
    Support(&'a str),
}

impl StressSource<'_> {
    /// Whether `constant` says that it stays constant.
    #[must_use]
    pub fn stays(self, constant: &WireFatigueConstant) -> bool {
        match self {
            Self::Load(name) => constant.loads.iter().any(|n| n == name),
            Self::Temperature => constant.temperature,
            Self::Support(name) => constant.supports.iter().any(|n| n == name),
        }
    }

    /// Says in `constant` whether it stays constant.
    pub fn set(self, constant: &mut WireFatigueConstant, stays: bool) {
        let list = |names: &mut Vec<String>, name: &str| {
            names.retain(|n| n != name);
            if stays {
                names.push(name.to_owned());
            }
        };
        match self {
            Self::Load(name) => list(&mut constant.loads, name),
            Self::Temperature => constant.temperature = stays,
            Self::Support(name) => list(&mut constant.supports, name),
        }
    }
}

/// What makes the stress of `study`: its mechanical loads, its temperature change and its moved supports.
#[must_use]
pub fn stress_sources(study: &FeaStudy) -> Vec<StressSource<'_>> {
    let moves = |by: &[Option<f64>]| by.iter().flatten().any(|v| *v != 0.0);
    let moved = study.constraints.iter().filter_map(|support| match support {
        WireConstraint::Displacement { name, values_m, .. } if moves(values_m) => Some(StressSource::Support(name)),
        WireConstraint::Cylindrical { name, radial_m, axial_m, tangential_m, .. } if moves(&[*radial_m, *axial_m, *tangential_m]) => {
            Some(StressSource::Support(name))
        }
        _ => None,
    });
    let loads = study.loads.iter().filter(|l| !l.is_thermal()).map(|l| StressSource::Load(l.name()));
    let temperature = study.analysis.is_thermal_stress().then_some(StressSource::Temperature);
    loads.chain(temperature).chain(moved).collect()
}

/// Whether the stresses of the loads of such a study add up, so that some of them can stay constant.
#[must_use]
pub fn takes_constant_loads(analysis: &WireAnalysisType) -> bool {
    analysis.is_static() || analysis.is_thermal_stress()
}

/// What is wrong with the constant loads of a study, if anything: a study whose stresses do not add up, a name that is
/// not one load of it, a support that does not move, or nothing left to change.
#[must_use]
pub fn constant_problem(study: &FeaStudy) -> Option<String> {
    let constant = study.fatigue.as_ref()?.constant.as_ref().filter(|c| **c != WireFatigueConstant::default())?;
    if !takes_constant_loads(&study.analysis) {
        return Some(
            "`fatigue.constant` needs a static or a thermal stress study: in a nonlinear one the stresses of the loads do not add up. Give \
             `fatigue` without it, solve each end of the load cycle as its own study and set the load ratio from the two"
                .into(),
        );
    }
    if constant.temperature && !study.analysis.is_thermal_stress() {
        return Some("`fatigue.constant.temperature` needs a thermal stress study".into());
    }
    let loads: Vec<&str> = study.loads.iter().filter(|l| !l.is_thermal()).map(|l| l.name()).collect();
    let supports: Vec<&str> = study.constraints.iter().filter(|c| !c.is_thermal()).map(|c| c.name()).collect();
    for (field, what, names, known) in [("loads", "mechanical load", &constant.loads, loads), ("supports", "support", &constant.supports, supports)] {
        for (i, name) in names.iter().enumerate() {
            if names.iter().take(i).any(|n| n == name) {
                return Some(format!("`fatigue.constant.{field}` lists `{name}` twice"));
            }
            match known.iter().filter(|n| *n == name).count() {
                1 => {}
                0 => return Some(format!("`fatigue.constant.{field}` names `{name}`, which is no {what} of the study")),
                n => {
                    return Some(format!("`fatigue.constant.{field}` names `{name}`, but {n} have that name: give each a name of its own first"));
                }
            }
        }
    }
    let sources = stress_sources(study);
    if let Some(name) = constant.supports.iter().find(|n| !sources.contains(&StressSource::Support(n))) {
        return Some(format!(
            "`fatigue.constant.supports` names `{name}`, which does not move, so it adds no stress that could stay constant: name a load, a support \
             that is set to move its face, or the temperature"
        ));
    }
    let all_stay = !sources.is_empty() && sources.iter().all(|s| s.stays(constant));
    all_stay.then(|| "`fatigue.constant` lists every load, so nothing changes and there is no fatigue: leave out the ones that come and go".into())
}

/// A repeated key is ambiguous. Keep it in the index so it cannot be taken for a missing one.
fn unique<K: Ord, V>(entries: impl Iterator<Item = (K, V)>) -> BTreeMap<K, Option<V>> {
    let mut index = BTreeMap::new();
    for (key, value) in entries {
        index.entry(key).and_modify(|v| *v = None).or_insert(Some(value));
    }
    index
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TargetBody<'a> {
    /// Only comparable to another unbound single-body study with the same name.
    Legacy(&'a str),
    Placement(&'a FeaBodyKey),
}

/// Give body zero of a single-body study the same identity as its assembly entry.
/// Its persistent key lives in separate metadata. Only an unbound legacy study may
/// consult the live world name. Stored assembly labels can be stale or shared.
fn targets<'a>(study: &'a FeaStudy, binding: Option<&'a FeaBodyKey>, live: &'a [LiveBodyEntry]) -> Option<Vec<TargetBody<'a>>> {
    if study.is_multibody() {
        return Some(study.bodies.iter().map(|b| TargetBody::Placement(&b.key)).collect());
    }
    let target = if let Some(key) = binding {
        TargetBody::Placement(key)
    } else {
        let mut matches = live.iter().filter(|entry| entry.world_name == study.body);
        match (matches.next(), matches.next()) {
            (Some(entry), None) => TargetBody::Placement(&entry.key),
            (None, None) => TargetBody::Legacy(&study.body),
            _ => return None,
        }
    };
    Some(vec![target])
}

/// Keep every physical parameter, but compare the faces as the worker resolves them.
/// A selection has no order. Body indices can change when the assembly is reordered.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Definition<'a> {
    parameters: Vec<u8>,
    faces: Vec<(TargetBody<'a>, String)>,
}

/// A reversed vector can carry a negative zero. Compare it as Rust compares the
/// original components, with no tolerance for changes to nonzero loads.
fn normalize_zero(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Array(values) => values.iter_mut().for_each(normalize_zero),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(normalize_zero),
        serde_json::Value::Number(n) if n.is_f64() && n.as_f64() == Some(0.0) => *value = 0.0.into(),
        _ => {}
    }
}

fn definition<'a>(item: &impl serde::Serialize, refs: Vec<WireFaceRef>, bodies: &[TargetBody<'a>]) -> Option<Definition<'a>> {
    let mut wire = serde_json::to_value(item).ok()?;
    let fields = wire.as_object_mut()?;
    fields.remove("name")?;
    fields.remove("face_names");
    fields.remove("face_refs");
    fields.values_mut().for_each(normalize_zero);
    let mut faces = Vec::with_capacity(refs.len());
    for r in refs {
        faces.push((*bodies.get(r.body as usize)?, r.face));
    }
    faces.sort_unstable();
    Some(Definition { parameters: serde_json::to_vec(fields).ok()?, faces })
}

/// A name can survive a magnitude edit. A definition can survive a rename. If those
/// two ways of identifying a steady source conflict, ask for the choice again.
fn followed<'a, T: serde::Serialize + PartialEq>(
    before: &'a [T],
    after: &'a [T],
    [old_bodies, new_bodies]: [&[TargetBody<'a>]; 2],
    name: fn(&T) -> &str,
    faces: fn(&T) -> Vec<WireFaceRef>,
    steady: &[String],
) -> Option<BTreeMap<&'a str, &'a str>> {
    let same_bodies = old_bodies == new_bodies;
    if same_bodies && before == after {
        return Some(before.iter().map(|item| (name(item), name(item))).collect());
    }
    let named = |items: &'a [T]| unique(items.iter().map(|item| (name(item), item)));
    let (old, new) = (named(before), named(after));
    if steady.iter().any(|n| matches!(new.get(n.as_str()), Some(None))) {
        return None;
    }
    let mut pairs = BTreeMap::new();
    let placements =
        |item: &T, bodies: &[TargetBody<'a>]| faces(item).into_iter().map(|r| bodies.get(r.body as usize).copied()).collect::<Option<BTreeSet<_>>>();
    for (&key, item) in &old {
        if let (Some(a), Some(Some(b))) = (item, new.get(key))
            && std::mem::discriminant(*a) == std::mem::discriminant(*b)
        {
            // Reusing the same load or support name on another placement is a
            // replacement even if there is no second load with which it swapped.
            if (!same_bodies || (old_bodies.len() > 1 && *a != *b)) && placements(a, old_bodies)? != placements(b, new_bodies)? {
                if steady.iter().any(|n| n == key) {
                    return None;
                }
                continue;
            }
            pairs.insert(key, key);
        }
    }
    // Set aside unchanged items first. This lets one of two identical loads be
    // renamed unambiguously. Include changed items even when they kept their names:
    // swapping the names of two forces otherwise looks like two magnitude edits.
    // An unselected name may occur more than once. Its definitions can still
    // conflict with a steady source, even though the name cannot be followed.
    let changed = |items: &'a [T], to: &BTreeMap<&'a str, Option<&T>>, from_bodies: &[TargetBody<'a>], to_bodies: &[TargetBody<'a>]| {
        let mut definitions = BTreeMap::<Definition<'a>, Vec<&'a str>>::new();
        for item in items {
            let key = name(item);
            let other = to.get(key).copied().flatten();
            if same_bodies && other == Some(item) {
                continue;
            }
            let this = definition(item, faces(item), from_bodies)?;
            if let Some(other) = other
                && this == definition(other, faces(other), to_bodies)?
            {
                continue;
            }
            definitions.entry(this).or_default().push(key);
        }
        Some(definitions)
    };
    let added = changed(after, &old, new_bodies, old_bodies)?;
    let stays = |key: &&str| steady.iter().any(|n| n == *key);
    for (definition, removed) in changed(before, &new, old_bodies, new_bodies)? {
        let Some(candidates) = added.get(&definition) else { continue };
        match (removed.as_slice(), candidates.as_slice()) {
            ([from], [to])
                if !new.contains_key(from)
                    && !old.contains_key(to)
                    && old.get(from).is_some_and(Option::is_some)
                    && new.get(to).is_some_and(Option::is_some) =>
            {
                pairs.insert(*from, *to);
            }
            ([from], [to]) if stays(from) == stays(to) => {}
            _ if removed.iter().chain(candidates).any(stays) => return None,
            _ => {}
        }
    }
    Some(pairs)
}

/// Keeps the constant loads of `after` in step with its loads and supports, which an edit of `before` changed; a support
/// that no longer moves goes too. Where that ends the choice, or a load came that it was not made for, the study is as if nothing was said, so its result warns
/// again. Returns what to tell of that.
pub(crate) fn follow_constant(before: &FeaStudy, after: &mut FeaStudy, bindings: [Option<&FeaBodyKey>; 2], live: &[LiveBodyEntry]) -> Option<String> {
    const CONFIRM: &str = "The study no longer says which loads stay constant in the fatigue cycle, so all of them rise and fall together. Say it again in its fatigue settings";
    let constant = after.fatigue.as_ref()?.constant.clone()?;
    let placements = targets(before, bindings[0], live).zip(targets(after, bindings[1], live));
    let pairs = placements.and_then(|(old, new)| {
        let bodies = [old.as_slice(), new.as_slice()];
        let loads = followed(&before.loads, &after.loads, bodies, WireLoad::name, WireLoad::resolved_face_refs, &constant.loads)?;
        let supports =
            followed(&before.constraints, &after.constraints, bodies, WireConstraint::name, WireConstraint::resolved_face_refs, &constant.supports)?;
        Some((loads, supports))
    });
    let Some((loads, supports)) = pairs else {
        after.fatigue.as_mut()?.constant = None;
        return Some(CONFIRM.into());
    };
    let follow =
        |names: &[String], pairs: &BTreeMap<&str, &str>| names.iter().filter_map(|n| pairs.get(n.as_str()).map(|s| (*s).to_owned())).collect();
    let mut kept = WireFatigueConstant {
        loads: follow(&constant.loads, &loads),
        supports: follow(&constant.supports, &supports),
        temperature: constant.temperature && after.analysis.is_thermal_stress(),
    };
    let none = WireFatigueConstant::default();
    let sources = stress_sources(after);
    kept.supports.retain(|name| sources.contains(&StressSource::Support(name)));
    let count = |c: &WireFatigueConstant| c.loads.len() + c.supports.len() + usize::from(c.temperature);
    // Explicit "None" covers only the sources the user saw, even when one left and another took its place.
    let is_new = constant == none && {
        let known: Vec<_> = stress_sources(before)
            .into_iter()
            .filter_map(|source| match source {
                StressSource::Load(name) => loads.get(name).copied().map(StressSource::Load),
                StressSource::Support(name) => supports.get(name).copied().map(StressSource::Support),
                StressSource::Temperature => Some(StressSource::Temperature),
            })
            .collect();
        sources.iter().any(|source| !known.contains(source))
    };
    let is_over = constant != none && (kept == none || sources.iter().all(|s| s.stays(&kept)));
    let lost = count(&kept) < count(&constant);
    let told = if is_new || is_over {
        Some(CONFIRM)
    } else {
        lost.then_some("A load or moved support that stays constant in the fatigue cycle is gone from the study and from its fatigue settings")
    };
    if let Some(fatigue) = &mut after.fatigue {
        fatigue.constant = if is_new || is_over { None } else { Some(kept) };
    }
    told.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn follow_constant(before: &FeaStudy, after: &mut FeaStudy) -> Option<String> {
        super::follow_constant(before, after, [None, None], &[])
    }

    fn study(analysis: serde_json::Value, loads: &[&str], constant: serde_json::Value) -> FeaStudy {
        let loads: Vec<_> =
            loads.iter().map(|n| json!({"kind": "force_on_faces", "name": n, "face_names": ["F"], "force_n": [1.0, 0.0, 0.0]})).collect();
        let mut fatigue = json!({"ultimate_pa": 400e6, "endurance_pa": 170e6});
        if !constant.is_null() {
            fatigue["constant"] = constant;
        }
        serde_json::from_value(json!({
            "id": "s", "name": "S", "body": "B", "analysis": analysis, "loads": loads, "fatigue": fatigue,
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "constraints": [
                {"kind": "fixed", "name": "Clamp", "face_names": ["A"]},
                {"kind": "displacement", "name": "Jack", "face_names": ["C"], "values_m": [0.001, null, null]},
                {"kind": "displacement", "name": "Roller", "face_names": ["D"], "values_m": [0.0, null, null]}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn what_makes_stress_is_what_the_solver_counts() {
        let of = |analysis| stress_sources(&study(analysis, &["Pull", "Weight"], json!(null))).len();
        assert_eq!(of(json!({"kind": "static"})), 3, "two loads and the jack, not the roller or the clamp");
        assert_eq!(of(json!({"kind": "thermal_stress", "reference_temp_c": 20.0})), 4);
        let mut constant = WireFatigueConstant::default();
        for source in [StressSource::Load("Weight"), StressSource::Support("Jack"), StressSource::Temperature] {
            source.set(&mut constant, true);
            source.set(&mut constant, true);
            assert!(source.stays(&constant));
        }
        assert_eq!(constant, WireFatigueConstant { loads: vec!["Weight".into()], supports: vec!["Jack".into()], temperature: true });
        StressSource::Load("Weight").set(&mut constant, false);
        assert!(constant.loads.is_empty());
    }

    #[test]
    fn a_choice_that_makes_no_sense_is_refused() {
        let (linear, heated) = (json!({"kind": "static"}), json!({"kind": "thermal_stress", "reference_temp_c": 20.0}));
        let problem = |analysis: &serde_json::Value, loads: &[&str], constant| constant_problem(&study(analysis.clone(), loads, constant));
        for (loads, constant, part) in [
            (&["Pull", "Weight"][..], json!({"loads": ["Wieght"]}), "`Wieght`, which is no mechanical load"),
            (&["Pull", "Weight"], json!({"loads": ["Weight", "Weight"]}), "twice"),
            (&["Pull", "Weight", "Weight"], json!({"loads": ["Weight"]}), "2 have that name"),
            (&["Pull"], json!({"supports": ["Lift"]}), "`Lift`, which is no support"),
            (&["Pull"], json!({"supports": ["Clamp"]}), "`Clamp`, which does not move, so it adds no stress"),
            (&["Pull", "Weight"], json!({"loads": ["Weight"], "supports": ["Jack", "Roller"]}), "`Roller`, which does not move"),
            (&["Pull"], json!({"loads": ["Pull"], "supports": ["Jack"]}), "nothing changes"),
            (&["Pull"], json!({"temperature": true}), "needs a thermal stress study"),
        ] {
            let said = problem(&linear, loads, constant).unwrap();
            assert!(said.contains(part), "{part}: {said}");
        }
        assert_eq!(problem(&linear, &["Pull", "Weight"], json!({"loads": ["Weight"], "supports": ["Jack"]})), None);
        assert_eq!(problem(&heated, &["Pull"], json!({"temperature": true})), None);
        let nonlinear = serde_json::to_value(WireAnalysisType::nonlinear_default()).unwrap();
        assert!(problem(&nonlinear, &["Pull", "Weight"], json!({"loads": ["Weight"]})).unwrap().contains("do not add up"));
        for constant in [json!(null), json!({})] {
            assert_eq!(problem(&nonlinear, &["Pull", "Weight"], constant), None);
        }
    }

    #[test]
    fn a_reused_load_name_cannot_move_the_steady_part_of_a_cycle() {
        let force = |name: &str, n: f64| WireLoad::ForceOnFaces {
            name: name.into(),
            face_names: vec!["F".into()],
            face_refs: vec![],
            force_n: [n, 0.0, 0.0],
        };
        let mut before = study(json!({"kind":"static"}), &[], json!({"loads":["Weight"], "supports":["Jack"]}));
        before.loads = vec![force("Weight", 1_000.0), force("Pull", 16_500.0)];
        let edit = |loads| {
            let mut after = before.clone();
            after.loads = loads;
            let warning = follow_constant(&before, &mut after);
            assert_eq!(constant_problem(&after), None);
            (after.fatigue.unwrap().constant, warning)
        };
        // Two distinct physical definitions trade names. Even the still-present
        // steady support must not hide a need to review the cycle.
        for swapped in [
            vec![force("Pull", 1_000.0), force("Weight", 16_500.0)],
            vec![force("Weight", 16_500.0), force("Pull", 1_000.0)],
            vec![force("Weight", 16_500.0), force("Dead", 1_000.0)],
            vec![force("Weight", 16_500.0), force("Pull", 2_000.0)],
            vec![force("Weight", 16_500.0), force("Left", 1_000.0), force("Right", 1_000.0)],
            vec![force("Pull", 16_500.0), force("New", 1_000.0), force("New", 3_000.0)],
            vec![force("Weight", 1_000.0), force("Weight", 16_500.0)],
        ] {
            let (choice, warning) = edit(swapped);
            assert_eq!(choice, None);
            assert!(warning.unwrap().contains("Say it again"));
        }
        for (loads, expected) in [
            (vec![force("Pull", 16_500.0), force("Weight", 1_000.0)], "Weight"),
            (vec![force("Pull", 12_000.0), force("Weight", 2_000.0)], "Weight"),
            (vec![force("Pull", 16_500.0), force("Dead", 1_000.0)], "Dead"),
            (vec![force("Live", 16_500.0), force("Dead", 1_000.0)], "Dead"),
        ] {
            let (choice, warning) = edit(loads);
            assert_eq!(warning, None);
            let choice = choice.unwrap();
            assert_eq!(choice.loads, [expected]);
            assert_eq!(choice.supports, ["Jack"]);
        }

        // Varying sources can share a name. That must not hide a swap with one
        // of them, or make its name a safe destination for a rename.
        before.loads.push(force("Pull", 3_000.0));
        let mut after = before.clone();
        after.loads = vec![force("Pull", 1_000.0), force("Weight", 16_500.0), force("Pull", 3_000.0)];
        assert!(follow_constant(&before, &mut after).unwrap().contains("Say it again"));
        assert!(after.fatigue.unwrap().constant.is_none());
    }

    #[test]
    fn load_identity_uses_the_resolved_faces_even_when_their_representation_and_order_change() {
        let force = |name: &str, n: f64, qualified: bool| WireLoad::ForceOnFaces {
            name: name.into(),
            face_names: if qualified { vec![] } else { vec!["A".into(), "B".into()] },
            face_refs: if qualified { ["B", "A"].map(|face| WireFaceRef { body: 0, face: face.into() }).to_vec() } else { vec![] },
            force_n: [n, 0.0, 0.0],
        };
        let mut before = study(json!({"kind":"static"}), &[], json!({"loads":["Weight"]}));
        before.loads = vec![force("Weight", 1_000.0, false), force("Pull", 16_500.0, false)];
        let mut swapped = before.clone();
        swapped.loads = vec![force("Pull", 1_000.0, true), force("Weight", 16_500.0, true)];
        let mut signed_zero = swapped.clone();
        for load in &mut signed_zero.loads {
            if let WireLoad::ForceOnFaces { force_n, .. } = load {
                force_n[1] = -0.0;
            }
        }
        assert!(follow_constant(&before, &mut signed_zero).is_some());
        assert!(signed_zero.fatigue.unwrap().constant.is_none());
        let mut reversed = before.clone();
        assert!(follow_constant(&swapped, &mut reversed).unwrap().contains("Say it again"));
        assert!(reversed.fatigue.unwrap().constant.is_none());
        assert!(follow_constant(&before, &mut swapped).unwrap().contains("Say it again"));
        assert!(swapped.fatigue.unwrap().constant.is_none());

        // Reordering, a unique rename and a magnitude edit still preserve identity.
        for (loads, steady) in [
            (vec![force("Pull", 16_500.0, true), force("Weight", 1_000.0, true)], "Weight"),
            (vec![force("Pull", 10_000.0, true), force("Weight", 2_000.0, true)], "Weight"),
            (vec![force("Pull", 16_500.0, true), force("Dead", 1_000.0, true)], "Dead"),
        ] {
            let mut after = before.clone();
            after.loads = loads;
            assert_eq!(follow_constant(&before, &mut after), None);
            assert_eq!(after.fatigue.unwrap().constant.unwrap().loads, [steady]);
        }

        // Remove unchanged names by their resolved definition as well. Otherwise
        // two identical loads changing encoding look like an ambiguous double rename.
        before.loads[1] = force("Pull", 1_000.0, false);
        let mut after = before.clone();
        after.loads = vec![force("Pull", 1_000.0, true), force("Dead", 1_000.0, true)];
        assert_eq!(follow_constant(&before, &mut after), None);
        assert_eq!(after.fatigue.unwrap().constant.unwrap().loads, ["Dead"]);
        let mut ambiguous = before.clone();
        ambiguous.loads = vec![force("Live", 1_000.0, true), force("Dead", 1_000.0, true)];
        assert!(follow_constant(&before, &mut ambiguous).is_some());
        assert!(ambiguous.fatigue.unwrap().constant.is_none());
    }

    #[test]
    fn support_identity_uses_qualified_faces_in_preference_to_legacy_names() {
        let motion = |name: &str, first: &str, qualified: bool| WireConstraint::Displacement {
            name: name.into(),
            face_names: if qualified { vec!["Unused".into()] } else { vec![first.into(), format!("{first}2")] },
            face_refs: if qualified {
                vec![WireFaceRef { body: 0, face: format!("{first}2") }, WireFaceRef { body: 0, face: first.into() }]
            } else {
                vec![]
            },
            values_m: [Some(0.001), None, None],
        };
        let mut before = study(json!({"kind":"static"}), &["Pull"], json!({"supports":["Fit"]}));
        before.constraints = vec![motion("Fit", "C", false), motion("Slide", "D", false)];
        let mut after = before.clone();
        after.constraints = vec![motion("Slide", "C", true), motion("Fit", "D", true)];
        assert!(follow_constant(&before, &mut after).is_some());
        assert!(after.fatigue.unwrap().constant.is_none());
        let mut after = before.clone();
        after.constraints = vec![motion("Slide", "D", true), motion("Preload", "C", true)];
        assert_eq!(follow_constant(&before, &mut after), None);
        assert_eq!(after.fatigue.unwrap().constant.unwrap().supports, ["Preload"]);
    }

    #[test]
    fn face_identity_follows_the_assembly_placement_through_a_body_reorder() {
        let force = |name: &str, body| WireLoad::ForceOnFaces {
            name: name.into(),
            face_names: vec![],
            face_refs: vec![WireFaceRef { body, face: "F".into() }],
            force_n: [1_000.0, 0.0, 0.0],
        };
        let mut before = study(json!({"kind":"static"}), &[], json!({"loads":["Weight"]}));
        before.bodies = serde_json::from_value(json!([
            {"key":{"definition":"Part","occurrence_path":[1]}},
            {"key":{"definition":"Part","occurrence_path":[2]}}
        ]))
        .unwrap();
        before.constraints.clear();
        before.loads = vec![force("Weight", 0), force("Pull", 1)];
        let mut swapped = before.clone();
        swapped.bodies.swap(0, 1);
        // An identical wire list now points to the other placement.
        let mut remapped = swapped.clone();
        assert!(follow_constant(&before, &mut swapped).is_some());
        assert!(swapped.fatigue.unwrap().constant.is_none());
        remapped.loads = vec![force("Pull", 0), force("Dead", 1)];
        assert_eq!(follow_constant(&before, &mut remapped), None);
        assert_eq!(remapped.fatigue.unwrap().constant.unwrap().loads, ["Dead"]);
    }

    #[test]
    fn a_one_body_edit_keeps_a_rename_but_cannot_swap_the_constant_force() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = solidcraft_engine::schema::ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        let bodies = |assembly| if assembly { json!([{"key":{"definition":"Bar"}, "label":"Bar"}]) } else { json!([]) };
        let force = |name: &str, n: f64, assembly: bool| {
            let mut load = json!({"kind":"force_on_faces", "name":name, "force_n":[n,0.0,0.0]});
            if assembly {
                load["face_refs"] = json!([{"body":0, "face":"F1:+x"}]);
            } else {
                load["face_names"] = json!(["F1:+x"]);
            }
            load
        };
        // Exercise both directions through the command that owns single-body
        // bindings, including the round trip through document metadata.
        for (id, assembly) in [("collapse", true), ("expand", false)] {
            s.execute(
                "sim.study.create",
                &json!({
                    "id":id, "name":id, "body":"Bar", "bodies":bodies(assembly), "use_cad_material":false,
                    "constraints":[{"kind":"fixed", "name":"Clamp", "face_names":["F1:-x"]}],
                    "loads":[force("Weight",1_000.0,assembly),force("Pull",16_500.0,assembly)],
                    "fatigue":{"ultimate_pa":400e6,"endurance_pa":170e6,"constant":{"loads":["Weight"]}}
                }),
            )
            .unwrap();
            let renamed = s
                .execute(
                    "sim.study.update",
                    &json!({
                        "id":id, "bodies":bodies(!assembly), "loads":[force("Pull",16_500.0,!assembly),force("Dead",1_000.0,!assembly)]
                    }),
                )
                .unwrap();
            assert_eq!(renamed["study"]["fatigue"]["constant"]["loads"], json!(["Dead"]), "{renamed}");
            let swapped = s
                .execute(
                    "sim.study.update",
                    &json!({
                        "id":id, "bodies":bodies(assembly), "loads":[force("Dead",16_500.0,assembly),force("Pull",1_000.0,assembly)]
                    }),
                )
                .unwrap();
            assert!(swapped["study"]["fatigue"]["constant"].is_null(), "{swapped}");
            assert!(swapped["param_warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("Say it again")), "{swapped}");
        }
    }

    #[test]
    fn the_retained_placement_identifies_a_moving_support_even_with_shared_labels() {
        let mut before = study(json!({"kind":"static"}), &["Pull"], json!({"supports":["Jack"]}));
        before.bodies = serde_json::from_value(json!([
            {"key":{"definition":"Part","occurrence_path":[1]},"label":"B"},
            {"key":{"definition":"Part","occurrence_path":[2]},"label":"B"}
        ]))
        .unwrap();
        let motion = |name: &str, body: u32, x: f64| WireConstraint::Displacement {
            name: name.into(),
            face_names: vec![],
            face_refs: vec![WireFaceRef { body, face: "C".into() }],
            values_m: [Some(x), None, None],
        };
        before.constraints = vec![motion("Jack", 1, 0.001), motion("Slide", 1, 0.003)];
        let retained = &before.bodies[1].key;
        let collapsed = crate::assembly::with_bodies_report_for(&before, vec![], None, Some(1)).study;
        let mut renamed = collapsed.clone();
        if let WireConstraint::Displacement { name, .. } = &mut renamed.constraints[0] {
            *name = "Preload".into();
        }
        assert_eq!(super::follow_constant(&before, &mut renamed, [None, Some(retained)], &[]), None);
        assert_eq!(renamed.fatigue.unwrap().constant.unwrap().supports, ["Preload"]);

        let mut reordered =
            crate::assembly::with_bodies_report_for(&collapsed, before.bodies.iter().rev().cloned().collect(), Some(retained), None).study;
        assert_eq!(super::follow_constant(&collapsed, &mut reordered, [Some(retained), None], &[]), None);
        assert_eq!(reordered.fatigue.unwrap().constant.unwrap().supports, ["Jack"]);
        let mut swapped = before.clone();
        swapped.constraints = vec![motion("Slide", 1, 0.001), motion("Jack", 1, 0.003)];
        assert!(super::follow_constant(&collapsed, &mut swapped, [Some(retained), None], &[]).is_some());
        assert!(swapped.fatigue.unwrap().constant.is_none());

        // A change of the targeted occurrence is enough even without a name swap.
        let mut moved = before.clone();
        moved.constraints[0] = motion("Jack", 0, 0.001);
        assert!(follow_constant(&before, &mut moved).is_some());
        assert!(moved.fatigue.unwrap().constant.is_none());
    }

    #[test]
    fn the_same_world_name_is_not_proof_that_the_constant_load_stayed_on_the_same_body() {
        let key = |id| FeaBodyKey { definition: "Part".into(), occurrence_path: vec![id] };
        let live = [1, 2].map(|id| LiveBodyEntry { key: key(id), world_name: "B".into() });
        for constant in [json!({"loads":["Weight"]}), json!({})] {
            let before = study(json!({"kind":"static"}), &["Pull", "Weight"], constant);
            let mut after = before.clone();
            let old = Some(&live[0].key);
            assert_eq!(super::follow_constant(&before, &mut after, [old, old], &live), None);
            assert_eq!(after.fatigue, before.fatigue);
            // An unbound legacy study can use a unique live name, never a guess.
            assert_eq!(super::follow_constant(&before, &mut after, [None, old], &live[..1]), None);
            for (bindings, entries) in [([old, None], &live[1..]), ([None, old], &live[..]), ([old, Some(&live[1].key)], &live[..])] {
                let mut after = before.clone();
                assert!(super::follow_constant(&before, &mut after, bindings, entries).is_some());
                assert!(after.fatigue.unwrap().constant.is_none());
            }
        }
    }

    #[test]
    fn prescribed_motions_follow_unambiguous_edits_and_require_review_after_a_name_swap() {
        let motion = |name: &str, face: &str, x: f64| WireConstraint::Displacement {
            name: name.into(),
            face_names: vec![face.into()],
            face_refs: vec![],
            values_m: [Some(x), None, None],
        };
        let mut before = study(json!({"kind":"static"}), &["Pull"], json!({"supports":["Fit"]}));
        before.constraints = vec![motion("Fit", "C", 0.001), motion("Slide", "D", 0.003)];
        let mut after = before.clone();
        after.constraints = vec![motion("Slide", "C", 0.001), motion("Fit", "D", 0.003)];
        assert!(follow_constant(&before, &mut after).unwrap().contains("Say it again"));
        assert!(after.fatigue.unwrap().constant.is_none());
        for (constraints, expected) in [
            (vec![motion("Slide", "D", 0.003), motion("Preload", "C", 0.001)], "Preload"),
            (vec![motion("Slide", "D", 0.003), motion("Fit", "C", 0.002)], "Fit"),
        ] {
            let mut after = before.clone();
            after.constraints = constraints;
            assert_eq!(follow_constant(&before, &mut after), None);
            assert_eq!(after.fatigue.unwrap().constant.unwrap().supports, [expected]);
        }
    }

    #[test]
    fn the_choice_follows_the_loads() {
        let linear = json!({"kind": "static"});
        let run = |loads: &[&str], constant: serde_json::Value, edit: &dyn Fn(&mut FeaStudy)| {
            let before = study(linear.clone(), loads, constant);
            let mut after = before.clone();
            edit(&mut after);
            let told = follow_constant(&before, &mut after).is_some();
            assert_eq!(constant_problem(&after), None);
            (after.fatigue.unwrap().constant.map(|c| (c.loads, c.supports)), told)
        };
        let named = |loads: &[&str], supports: &[&str]| {
            let own = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
            Some((own(loads), own(supports)))
        };
        let rename = |at: usize, to: &'static str| {
            move |s: &mut FeaStudy| {
                if let WireLoad::ForceOnFaces { name, .. } = &mut s.loads[at] {
                    *name = to.into();
                }
            }
        };
        let weight = json!({"loads": ["Weight"]});
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &rename(1, "Load")), (named(&["Load"], &[]), false));
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &rename(0, "Load")), (named(&["Weight"], &[]), false));
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &|s| s.loads.swap(0, 1)), (named(&["Weight"], &[]), false));
        let rearranged = |s: &mut FeaStudy| {
            rename(1, "Dead load")(s);
            s.loads.swap(0, 1);
        };
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &rearranged), (named(&["Dead load"], &[]), false));
        assert_eq!(run(&["Pull", "Weight"], json!({}), &rearranged), (named(&[], &[]), false));
        // Both forces have the same definition, so a double rename gives no way to tell them apart.
        let ambiguous = |s: &mut FeaStudy| {
            rename(0, "Left")(s);
            rename(1, "Right")(s);
        };
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &ambiguous), (None, true));
        let replace = |s: &mut FeaStudy| {
            if let WireLoad::ForceOnFaces { name, force_n, .. } = &mut s.loads[1] {
                *name = "Axial".into();
                force_n[0] = 16_500.0;
            }
        };
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &replace), (None, true));
        assert_eq!(run(&["Pull", "Weight"], json!({}), &replace), (None, true));
        let new_kind = |s: &mut FeaStudy| s.loads[1] = WireLoad::Gravity { name: "Weight".into(), acceleration_m_s2: [0.0, -9.81, 0.0] };
        assert_eq!(run(&["Pull", "Weight"], weight.clone(), &new_kind), (None, true));
        let move_support = |s: &mut FeaStudy| {
            if let WireConstraint::Displacement { name, face_names, .. } = &mut s.constraints[1] {
                *name = "Feed".into();
                *face_names = vec!["Other".into()];
            }
        };
        assert_eq!(run(&["Pull"], json!({"supports": ["Jack"]}), &move_support), (None, true));
        assert_eq!(run(&["Pull"], json!({}), &move_support), (None, true));
        // Another load goes or comes: the choice stands.
        assert_eq!(run(&["Pull", "Push", "Weight"], weight.clone(), &|s| drop(s.loads.remove(0))), (named(&["Weight"], &[]), false));
        // The constant load goes: nothing is said any more, or only the rest of it.
        assert_eq!(run(&["Pull", "Weight"], weight, &|s| drop(s.loads.remove(1))), (None, true));
        let both = json!({"loads": ["Weight"], "supports": ["Jack"]});
        assert_eq!(run(&["Pull", "Weight"], both.clone(), &|s| drop(s.loads.remove(1))), (named(&[], &["Jack"]), true));
        // The jack stays, but no longer moves its face.
        let rest = |s: &mut FeaStudy| {
            if let WireConstraint::Displacement { values_m, .. } = &mut s.constraints[1] {
                values_m[0] = Some(0.0);
            }
        };
        assert_eq!(run(&["Pull", "Weight"], both.clone(), &rest), (named(&["Weight"], &[]), true));
        assert_eq!(run(&["Pull", "Weight"], json!({"supports": ["Jack"]}), &rest), (None, true));
        // The last changing load goes.
        assert_eq!(run(&["Pull", "Weight"], both, &|s| drop(s.loads.remove(0))), (None, true));
        // That none stays constant was said of the loads of then.
        assert_eq!(run(&["Pull", "Weight"], json!({}), &|s| drop(s.loads.remove(1))), (named(&[], &[]), false));
        let another = |s: &mut FeaStudy| {
            s.loads.push(s.loads[0].clone());
            rename(2, "New")(s);
        };
        assert_eq!(run(&["Pull", "Weight"], json!({}), &another), (None, true));
        assert_eq!(run(&["Pull", "Weight"], json!({"loads": ["Weight"]}), &another), (named(&["Weight"], &[]), false));
        // Nothing said, nothing to follow.
        assert_eq!(run(&["Pull", "Weight"], json!(null), &another), (None, false));
        // The heat goes with the kind of study.
        let mut before = study(json!({"kind": "thermal_stress", "reference_temp_c": 20.0}), &["Pull"], json!({"temperature": true}));
        before.constraints.truncate(1);
        let mut after = before.clone();
        after.analysis = WireAnalysisType::Static;
        assert!(follow_constant(&before, &mut after).is_some() && after.fatigue.unwrap().constant.is_none());
    }
}
