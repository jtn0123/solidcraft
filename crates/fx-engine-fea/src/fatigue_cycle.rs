//! Which loads of a study stay constant while the others go through the fatigue load cycle.
//!
//! The solver finds the stress of the changing loads by a solve of their own; here the choice is checked against the
//! study and follows its loads when they are renamed or removed.

use fx_fea_types::{FeaStudy, WireAnalysisType, WireConstraint, WireFatigueConstant};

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

/// The name that the item called `name` in `before` has in `after`, if it is still there: the same, or a new one in the
/// same place.
fn followed(name: &str, before: &[&str], after: &[&str]) -> Option<String> {
    if after.contains(&name) {
        return Some(name.to_owned());
    }
    let now = after.get(before.iter().position(|n| *n == name)?)?;
    (before.len() == after.len() && !before.contains(now)).then(|| (*now).to_owned())
}

/// Keeps the constant loads of `after` in step with its loads and supports, which an edit of `before` changed; a support
/// that no longer moves goes too. Where that ends the choice, or a load came that it was not made for, the study is as if nothing was said, so its result warns
/// again. Returns what to tell of that.
pub(crate) fn follow_constant(before: &FeaStudy, after: &mut FeaStudy) -> Option<String> {
    let constant = after.fatigue.as_ref()?.constant.clone()?;
    let mut kept = {
        let names = |study: &'_ FeaStudy| -> [Vec<String>; 2] {
            [study.loads.iter().map(|l| l.name().to_owned()).collect(), study.constraints.iter().map(|c| c.name().to_owned()).collect()]
        };
        let ([old_loads, old_supports], [loads, supports]) = (names(before), names(after));
        let follow = |names: &[String], old: &[String], new: &[String]| -> Vec<String> {
            let [old, new] = [old, new].map(|list| list.iter().map(String::as_str).collect::<Vec<_>>());
            names.iter().filter_map(|n| followed(n, &old, &new)).collect()
        };
        WireFatigueConstant {
            loads: follow(&constant.loads, &old_loads, &loads),
            supports: follow(&constant.supports, &old_supports, &supports),
            temperature: constant.temperature && after.analysis.is_thermal_stress(),
        }
    };
    let none = WireFatigueConstant::default();
    let sources = stress_sources(after);
    kept.supports.retain(|name| sources.contains(&StressSource::Support(name)));
    let count = |c: &WireFatigueConstant| c.loads.len() + c.supports.len() + usize::from(c.temperature);
    let is_new = constant == none && sources.len() > stress_sources(before).len();
    let is_over = constant != none && (kept == none || sources.iter().all(|s| s.stays(&kept)));
    let lost = count(&kept) < count(&constant);
    let told = if is_new || is_over {
        Some(
            "The study no longer says which loads stay constant in the fatigue cycle, so all of them rise and fall together. Say it again in its fatigue settings",
        )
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
    use fx_fea_types::WireLoad;
    use serde_json::json;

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
