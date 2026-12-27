//! Fatigue strengths this program can name a source for, and what a result says about where its strengths
//! came from.
//!
//! Nothing here is stored in a study: a configuration whose three numbers equal a table entry came from
//! it, and typing over any of them ends that. A material without an entry gets no strengths at all.

use std::fmt::Write as _;

use cad_geom::det;
use fx_fea_types::{WireFatigueConfig, WireFatigueSummary, WireMaterial, WireMeanStressCorrection};

/// The fatigue strengths of one alloy, with their source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandbookStrengths {
    /// The names this program gives the material: its preset's, and the design library's.
    materials: [&'static str; 2],
    /// Yield strength of the material data the strengths belong to (Pa). A material of the same name
    /// with another yield strength is another alloy.
    yield_pa: f64,
    /// The alloy the strengths were measured on or are required of.
    pub alloy: &'static str,
    /// Ultimate tensile strength (Pa).
    pub ultimate_pa: f64,
    /// Fatigue strength for fully reversed axial load at [`Self::endurance_cycles`] (Pa).
    pub endurance_pa: f64,
    pub endurance_cycles: f64,
    /// Where the numbers come from.
    pub source: &'static str,
    /// The published line for a load with a mean stress, `log N = a - b log(S_max (1 - R)^c)` in ksi: a, b and c.
    mean_line: Option<[f64; 3]>,
}

/// Every material with strengths. The values and how they were read are in `docs/fx-fea-limits/fatigue.md`, section 20.
const HANDBOOK: &[HandbookStrengths] = &[
    HandbookStrengths {
        materials: ["Structural Steel", "Steel"],
        yield_pa: 250e6,
        alloy: "ASTM A36",
        ultimate_pa: 400e6,
        endurance_pa: 170e6,
        endurance_cycles: 1e6,
        source: "S_ut is the lowest that ASTM A36 allows; S_e is the usual rule for steel (half of S_ut, times 0.85 for axial load), not a test",
        mean_line: None,
    },
    HandbookStrengths {
        materials: ["Aluminum 6061-T6", "Aluminum"],
        yield_pa: 276e6,
        alloy: "aluminium 6061-T6",
        ultimate_pa: 310e6,
        endurance_pa: 82e6,
        endurance_cycles: 5e8,
        source: "S_ut from MIL-HDBK-5J; S_e from ASM Metals Handbook vol. 2, times 0.85 for axial load",
        // Figure 3.6.2.2.8, for R = -1, 0 and 0.5.
        mean_line: Some([20.68, 9.84, 0.63]),
    },
    HandbookStrengths {
        materials: ["Titanium Ti-6Al-4V", "Titanium"],
        yield_pa: 880e6,
        alloy: "annealed Ti-6Al-4V bar",
        ultimate_pa: 945e6,
        endurance_pa: 283e6,
        endurance_cycles: 1e7,
        source: "MIL-HDBK-5J",
        mean_line: None,
    },
];

/// Marin's surface factors for steel, `a S_ut^b` with S_ut in MPa (Shigley, Mechanical Engineering Design, Table
/// 6-2): the share of a polished specimen's endurance limit that a real surface keeps.
const MACHINED: [f64; 2] = [4.51, -0.265];
const HOT_ROLLED: [f64; 2] = [57.7, -0.718];
const FORGED: [f64; 2] = [272.0, -0.995];
/// The least that a surface is taken to keep on a soft metal, where the factors for steel say too little.
const ROUGH_ON_SOFT: f64 = 0.7;
/// Usual endurance limit of a polished steel specimen: this share of S_ut, and no more than so much (Shigley, Eq. 6-8).
const STEEL_SHARE: f64 = 0.5;
const STEEL_MOST_PA: f64 = 700e6;
/// The lower strengths are named in whole MPa, and typed so.
const ROUNDING_PA: f64 = 0.5e6;
/// Young's modulus by which a steel is told apart, as the worker does (Pa).
const STEEL_YOUNG_PA: std::ops::RangeInclusive<f64> = 180e9..=220e9;

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs()
}

/// The strengths known for `material`: its name and its yield strength must both match.
#[must_use]
pub fn handbook_strengths(material: &WireMaterial) -> Option<&'static HandbookStrengths> {
    let name = material.name.trim();
    let named = |h: &&HandbookStrengths| h.materials.iter().any(|m| m.eq_ignore_ascii_case(name));
    HANDBOOK.iter().find(named).filter(|h| material.yield_pa.is_some_and(|y| same(y, h.yield_pa)))
}

/// The strengths known for a part whose bodies are all of one alloy (one curve serves every body).
#[must_use]
pub fn shared_handbook_strengths<'a>(materials: impl IntoIterator<Item = &'a WireMaterial>) -> Option<&'static HandbookStrengths> {
    let mut found = materials.into_iter().map(handbook_strengths);
    let first = found.next().flatten()?;
    found.all(|h| h == Some(first)).then_some(first)
}

/// Where the strengths of a fatigue configuration came from, when nobody typed them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StrengthOrigin {
    Handbook(&'static HandbookStrengths),
    /// 1.4 times the yield strength, and half of that: what this program filled in without a word
    /// before it had handbook values.
    OldGuess,
}

/// The record that the strengths of `config` are.
fn on_record(config: &WireFatigueConfig) -> Option<&'static HandbookStrengths> {
    HANDBOOK.iter().find(|h| {
        same(config.ultimate_pa, h.ultimate_pa) && same(config.endurance_pa, h.endurance_pa) && same(config.endurance_cycles, h.endurance_cycles)
    })
}

/// The [`StrengthOrigin`] of `config`. `None`: they were typed in. `materials`: what the bodies are solved
/// with and the study's own material, from which the guess was made whatever the bodies were solved with.
#[must_use]
pub fn strength_origin<'a>(config: &WireFatigueConfig, materials: impl IntoIterator<Item = &'a WireMaterial>) -> Option<StrengthOrigin> {
    if let Some(h) = on_record(config) {
        return Some(StrengthOrigin::Handbook(h));
    }
    let halved = same(config.endurance_pa, 0.5 * config.ultimate_pa);
    let from_yield = |m: &WireMaterial| same(config.ultimate_pa, m.yield_pa.filter(|y| *y > 0.0).map_or(400e6, |y| 1.4 * y));
    let default_cycles = same(config.endurance_cycles, fx_fea_types::default_endurance_cycles());
    (halved && default_cycles && materials.into_iter().any(from_yield)).then_some(StrengthOrigin::OldGuess)
}

/// What a result says about strengths nobody typed: a note on handbook ones, a warning on guessed ones
/// and on those of another alloy than a body's (`own`: the study's material; `bodies`: name and material).
pub(crate) fn strength_remarks(config: &WireFatigueConfig, own: &WireMaterial, bodies: &[(&str, &WireMaterial)]) -> (Option<String>, Option<String>) {
    match strength_origin(config, bodies.iter().map(|(_, m)| *m).chain([own])) {
        None => (None, None),
        Some(StrengthOrigin::OldGuess) => (None, Some(old_guess_text())),
        Some(StrengthOrigin::Handbook(h)) => {
            let note = format!(
                "Fatigue strengths filled in for {}: S_ut {:.0} MPa, S_e {:.0} MPa at {:.0e} cycles ({})",
                h.alloy,
                h.ultimate_pa * 1e-6,
                h.endurance_pa * 1e-6,
                h.endurance_cycles,
                h.source
            );
            let other = bodies.iter().find(|(_, m)| handbook_strengths(m) != Some(h));
            (Some(note), other.map(|(name, m)| format!("Fatigue: the strengths are those of {}, but `{name}` is {}. Enter its own", h.alloy, m.name)))
        }
    }
}

fn surface_factor([a, b]: [f64; 2], ultimate_pa: f64) -> f64 {
    (a * det::powf(ultimate_pa * 1e-6, b)).min(1.0)
}

/// What `S_e` of a study says of the surface of the part, as far as can be told.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartSurface {
    /// A smooth polished one. On a machined and on a hot-rolled one `S_e` is this (Pa), and typed in it is [`Self::Lowered`].
    Polished([f64; 2]),
    /// No higher than on a machined one, so taken as lowered for the real one.
    Lowered,
    /// Typed for a metal without a usual strength to compare it with, or too soft for the factors to have a size. On a
    /// machined and on a hot-rolled surface a polished specimen's is this (Pa).
    Unknown([f64; 2]),
}

/// The [`PartSurface`] of `config`, against the strengths on record of the bodies' materials, or the usual one of a steel.
#[must_use]
pub fn part_surface<'a>(config: &WireFatigueConfig, materials: impl IntoIterator<Item = &'a WireMaterial>) -> PartSurface {
    let [machined, rolled] = [MACHINED, HOT_ROLLED].map(|f| surface_factor(f, config.ultimate_pa));
    let usual = |m: &WireMaterial| match handbook_strengths(m) {
        Some(h) if same(config.ultimate_pa, h.ultimate_pa) && same(config.endurance_cycles, h.endurance_cycles) => Some(h.endurance_pa),
        _ => STEEL_YOUNG_PA.contains(&m.young_pa).then_some((STEEL_SHARE * config.ultimate_pa).min(STEEL_MOST_PA)),
    };
    let usual = on_record(config).map(|h| h.endurance_pa).or_else(|| materials.into_iter().map(usual).reduce(|a, b| Some(a?.min(b?))).flatten());
    match usual.filter(|_| machined < 1.0) {
        Some(polished) if config.endurance_pa <= machined * polished + ROUNDING_PA => PartSurface::Lowered,
        Some(polished) => PartSurface::Polished([machined, rolled].map(|k| k * config.endurance_pa.min(polished))),
        None => PartSurface::Unknown([machined, rolled].map(|k| k * config.endurance_pa)),
    }
}

/// How many times too long the assumed curve's life at `S_e` is when the real endurance limit is `lower_pa`.
fn life_overstated(config: &WireFatigueConfig, lower_pa: f64) -> Option<f64> {
    let below_start = |s: f64| det::log10(0.9 * config.ultimate_pa / s);
    let share = 1.0 - below_start(config.endurance_pa) / below_start(lower_pa);
    let times = det::powf(config.endurance_cycles / 1e3, share);
    (config.sn_curve.is_empty() && times.is_finite() && times > 1.0).then_some(times)
}

/// What a result says about the surface of the part, and whether as a warning. It is only a note where the part would
/// last with a forged surface too, and where S_e is low enough to allow for the surface already.
pub(crate) fn surface_remark(
    config: &WireFatigueConfig,
    own: &WireMaterial,
    bodies: &[(&str, &WireMaterial)],
    result: &WireFatigueSummary,
) -> Option<(String, bool)> {
    let materials = || bodies.iter().map(|(_, m)| *m);
    let origin = strength_origin(config, materials().chain([own]));
    if origin == Some(StrengthOrigin::OldGuess) {
        return None;
    }
    let se = config.endurance_pa;
    let surface = part_surface(config, materials());
    let (what, [machined, rolled], rough) = match surface {
        PartSurface::Lowered => {
            let text = format!(
                "Fatigue: S_e = {:.0} MPa is taken to allow for the surface of the part, because it is no higher than on a machined one",
                se * 1e-6
            );
            return Some((text, false));
        }
        PartSurface::Polished(lower) if origin.is_some() => ("is that of a smooth polished surface", lower, ""),
        PartSurface::Polished(lower) => ("is taken as that of a smooth polished surface, as in most tables", lower, ""),
        PartSurface::Unknown(lower) => (
            "can be that of a smooth polished surface, as in most tables, or already lowered for the real one: for this metal the program cannot tell",
            lower,
            ", a rough guide here",
        ),
    };
    let is_unknown = matches!(surface, PartSurface::Unknown(_));
    let mut text = format!(
        "Fatigue: S_e = {:.0} MPa {what}. {}, ",
        se * 1e-6,
        if is_unknown { "If it is a polished one's" } else { "Unless the part is polished" }
    );
    let has_size = rolled < 0.98 * se;
    let less = |lower: f64| 100.0 * (1.0 - lower / se);
    let lasts = result.endurance_safety_factor.is_some_and(|sf| sf * surface_factor(FORGED, config.ultimate_pa).min(ROUGH_ON_SOFT) >= 1.0);
    if lasts {
        text += "its fatigue safety factors read too high";
        if has_size {
            let _ = write!(
                text,
                ": S_e is about {:.0}% lower if machined and {:.0}% if hot-rolled (Marin's factors for steel, in Shigley{rough})",
                less(machined).max(1.0),
                less(rolled)
            );
        }
        text += ". The part would last with a forged surface too";
        return Some((text, false));
    }
    let times = |n: f64| if n < 9.5 { format!("{n:.1}") } else { format!("{n:.0}") };
    text += "this life is too long: ";
    text += &match (life_overstated(config, machined), life_overstated(config, rolled)) {
        (Some(m), Some(r)) if has_size => format!(
            "near S_e by about {} times if machined and {} times if hot-rolled (Marin's factors for steel, in Shigley{rough})",
            times(m),
            times(r)
        ),
        _ => "a strength 10% lower cuts a long life to half or less".to_owned(),
    };
    if result.infinite_life {
        text += ". An infinite life can really be finite";
    }
    text += &match (has_size, is_unknown) {
        (true, false) => format!(
            ". The study has no setting for the surface: enter S_e as {:.0} MPa if machined or {:.0} MPa if hot-rolled",
            machined * 1e-6,
            rolled * 1e-6
        ),
        (true, true) => format!(". Then lower S_e once, by {:.0}% if machined or {:.0}% if hot-rolled", less(machined).max(1.0), less(rolled)),
        (false, _) => ". Shigley gives no size for a material this soft: enter an S_e tested with the real surface".to_owned(),
    };
    if !config.sn_curve.is_empty() {
        text += ", and lower the points of the curve at long lives by the same share";
    }
    if origin.is_none() {
        text += ". If yours is already for the real surface, this life stands";
    }
    Some((text, true))
}

/// The most that a life may be above the published one before the result says so.
const LIFE_ABOVE_LINE: f64 = 3.0;

/// A warning where Goodman's life under a mean stress is far above the published line of the bodies' alloy.
pub(crate) fn mean_stress_remark(config: &WireFatigueConfig, bodies: &[(&str, &WireMaterial)], result: &WireFatigueSummary) -> Option<String> {
    const KSI: f64 = 6.894_757e6;
    let of = shared_handbook_strengths(bodies.iter().map(|(_, m)| *m))?;
    let ([a, b, c], at) = (of.mean_line?, result.governing.as_ref()?);
    let is_its_curve = config.sn_curve.is_empty() && same(config.ultimate_pa, of.ultimate_pa) && same(config.endurance_cycles, of.endurance_cycles);
    if config.mean_stress != WireMeanStressCorrection::Goodman || !is_its_curve || at.mean_pa <= 0.0 {
        return None;
    }
    let highest = at.amplitude_pa + at.mean_pa;
    let line = det::powf(10.0, a - b * det::log10(highest / KSI * det::powf(2.0 * at.amplitude_pa / highest, c)));
    let times = result.min_life_cycles / line;
    (times.is_finite() && times > LIFE_ABOVE_LINE).then(|| {
        format!(
            "Fatigue: with this mean stress the Goodman life is {} {times:.1} times too long for {}, against the {line:.1e} cycles of the line in \
MIL-HDBK-5J. Choose Smith–Watson–Topper, which follows that line",
            if result.longer_than(result.min_life_cycles) { "at least" } else { "about" },
            of.alloy
        )
    })
}

fn old_guess_text() -> String {
    "Fatigue: S_ut and S_e are a guess that older versions of this program filled in, not data. Enter handbook or measured values".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad_material::{builtin_elastic_material, fallback_material};

    fn config(h: &HandbookStrengths) -> WireFatigueConfig {
        WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: h.ultimate_pa,
            endurance_pa: h.endurance_pa,
            endurance_cycles: h.endurance_cycles,
            design_cycles: 1e6,
            mean_stress: WireMeanStressCorrection::Goodman,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
        }
    }

    /// The line the worker assumes: 0.9 S_ut at 10³ cycles, S_e at its own cycles.
    fn assumed_life(h: &HandbookStrengths, stress_pa: f64) -> f64 {
        let start = 0.9 * h.ultimate_pa;
        let slope = det::log10(h.endurance_cycles / 1e3) / det::log10(h.endurance_pa / start);
        1e3 * det::powf(stress_pa / start, slope)
    }

    /// P1 to P3 of `docs/fx-fea-limits/fatigue.md`: fully reversed axial load against the lines of
    /// MIL-HDBK-5J (Figs. 3.6.2.2.8 and 5.4.1.1.8(a)) and of SAE 1015 normalised in Shigley, Table A-23.
    #[test]
    fn the_assumed_lives_are_within_a_factor_of_three_of_the_handbooks() {
        const KSI: f64 = 6.894_757e6;
        let aluminium = |n: f64| det::powf(10.0, (20.68 - det::log10(n)) / 9.84) * KSI / det::powf(2.0, 0.63);
        let titanium = |n: f64| det::powf(10.0, (19.18 - det::log10(n)) / 7.55) * KSI;
        let steel = |n: f64| 827e6 * det::powf(2.0 * n, -0.11);
        type Line<'a> = &'a dyn Fn(f64) -> f64;
        let lines: [(&str, Line<'_>, f64, f64, f64); 3] =
            [("Steel", &steel, 1e6, 1.0, 1.2), ("Aluminum", &aluminium, 1e8, 1.1, 2.9), ("Titanium", &titanium, 4e6, 0.4, 1.0)];
        for (name, stress, longest, lowest, highest) in lines {
            let h = handbook_strengths(&builtin_elastic_material(name, None).unwrap()).unwrap();
            for i in 0..=40 {
                let n = 1e4 * det::powf(longest / 1e4, f64::from(i) / 40.0);
                let s = stress(n);
                // At or below S_e no life is given.
                if s <= h.endurance_pa {
                    continue;
                }
                let ratio = assumed_life(h, s) / n;
                assert!((1.0 / 3.0..=3.0).contains(&ratio), "{name} at {n:.2e}: {ratio}");
                assert!((lowest..=highest).contains(&ratio), "{name} at {n:.2e}: {ratio} is not what the record says");
            }
        }
    }

    #[test]
    fn only_a_material_with_a_source_gets_strengths() {
        let library = |name: &str| builtin_elastic_material(name, None).unwrap();
        for name in ["ABS Plastic", "Brass", "Cast Iron", "Copper", "Glass", "Nylon", "PLA", "Polycarbonate", "Stainless Steel"] {
            assert_eq!(handbook_strengths(&library(name)), None, "{name}");
        }
        let aluminium = library("Aluminum");
        let of = handbook_strengths(&aluminium).unwrap();
        assert_eq!((of.ultimate_pa, of.endurance_pa, of.endurance_cycles), (310e6, 82e6, 5e8));
        // The name alone is not the alloy.
        assert_eq!(handbook_strengths(&WireMaterial { yield_pa: Some(145e6), ..aluminium.clone() }), None);
        assert_eq!(handbook_strengths(&WireMaterial { yield_pa: None, ..aluminium.clone() }), None);
        assert_eq!(handbook_strengths(&WireMaterial { name: "Aluminum 7075-T6".into(), ..aluminium.clone() }), None);
        // Two bodies share one curve: both must be of the alloy.
        let steel = fallback_material();
        assert_eq!(shared_handbook_strengths([&steel, &library("Steel")]).map(|h| h.alloy), Some("ASTM A36"));
        assert_eq!(shared_handbook_strengths([&steel, &aluminium]), None);
        assert_eq!(shared_handbook_strengths([&steel, &library("ABS Plastic")]), None);
        assert_eq!(shared_handbook_strengths([]), None);
    }

    #[test]
    fn a_result_names_the_source_of_strengths_nobody_typed() {
        let aluminium = builtin_elastic_material("Aluminum", None).unwrap();
        let steel = fallback_material();
        let of = config(handbook_strengths(&aluminium).unwrap());
        let (note, warning) = strength_remarks(&of, &steel, &[("Bar", &aluminium)]);
        let note = note.unwrap();
        for part in ["6061-T6", "310 MPa", "82 MPa at 5e8 cycles", "MIL-HDBK-5J"] {
            assert!(note.contains(part), "{part}: {note}");
        }
        assert_eq!(warning, None);
        // The design's material changed after the strengths were filled in.
        let (_, warning) = strength_remarks(&of, &steel, &[("Bar", &aluminium), ("Pin", &steel)]);
        let warning = warning.unwrap();
        assert!(warning.contains("`Pin` is Structural Steel") && warning.contains("6061-T6"), "{warning}");

        // Typing over any number ends the source.
        for typed in [
            WireFatigueConfig { ultimate_pa: 300e6, ..of.clone() },
            WireFatigueConfig { endurance_pa: 80e6, ..of.clone() },
            WireFatigueConfig { endurance_cycles: 1e8, ..of.clone() },
        ] {
            assert_eq!(strength_remarks(&typed, &steel, &[("Bar", &aluminium)]), (None, None), "{typed:?}");
        }
        // Another setting does not.
        let other = WireFatigueConfig { load_ratio: 0.0, design_cycles: 1e9, ..of.clone() };
        assert!(strength_remarks(&other, &steel, &[("Bar", &aluminium)]).0.is_some());

        // What an older version filled in for this material keeps its numbers, and is called a guess.
        let guess = WireFatigueConfig { ultimate_pa: 276e6 * 1.4, endurance_pa: 0.5 * (276e6 * 1.4), endurance_cycles: 1e6, ..of };
        let (note, warning) = strength_remarks(&guess, &aluminium, &[("Bar", &aluminium)]);
        assert!(note.is_none() && warning.unwrap().contains("a guess that older versions"));
        assert_eq!(strength_remarks(&guess, &steel, &[("Bar", &steel)]), (None, None), "the same numbers in steel were typed");
        // It came from the study's own steel, also where the body follows the design's aluminium.
        let from_steel = WireFatigueConfig { ultimate_pa: 1.4 * 250e6, endurance_pa: 0.5 * (1.4 * 250e6), ..guess.clone() };
        assert!(strength_remarks(&from_steel, &steel, &[("Bar", &aluminium)]).1.unwrap().contains("a guess that older versions"));
        assert_eq!(strength_remarks(&from_steel, &aluminium, &[("Bar", &aluminium)]), (None, None));
        let without_yield = WireFatigueConfig { ultimate_pa: 400e6, endurance_pa: 200e6, ..guess };
        assert_eq!(strength_origin(&without_yield, [&WireMaterial { yield_pa: None, ..steel }]), Some(StrengthOrigin::OldGuess));
    }

    /// A result with the given safety factor against S_e.
    fn result(endurance_sf: f64) -> WireFatigueSummary {
        serde_json::from_value(serde_json::json!({
            "load_ratio": -1.0, "mean_stress": "goodman", "min_life_cycles": 1e9, "max_damage": 0.0, "min_fatigue_sf": endurance_sf, "infinite_life": endurance_sf >= 1.0,
            "endurance_safety_factor": endurance_sf, "design_cycles": 1e6
        }))
        .unwrap()
    }

    /// The life that Shigley's factors take off, for strengths on record and typed ones: a warning with the size and
    /// what to enter.
    #[test]
    fn a_result_warns_that_its_strengths_are_a_polished_surfaces() {
        let (steel, aluminium) = (fallback_material(), builtin_elastic_material("Aluminum", None).unwrap());
        let a36 = config(handbook_strengths(&steel).unwrap());
        let said = |cfg: &WireFatigueConfig, m: &WireMaterial, sf: f64| surface_remark(cfg, &steel, &[("Bar", m)], &result(sf)).unwrap();
        let expect = |(text, is_warning): (String, bool), warns: bool, parts: &[&str]| {
            assert_eq!(is_warning, warns, "{text}");
            for part in parts {
                assert!(text.contains(part), "{part}: {text}");
            }
        };
        // Table 6-2 by hand: 4.51 x 400^-0.265 = 0.922 and 57.7 x 400^-0.718 = 0.781. The life at 170 MPa is then
        // 1000 x 1000^(log(360/170) / log(360/156.7)) = 5.1e5 cycles in place of 1e6.
        let sizes = [
            "170 MPa is that of a smooth polished surface. Unless the part is polished, this life is too long",
            "about 2.0 times if machined and 5.5 times if hot-rolled",
            "enter S_e as 157 MPa if machined or 133 MPa if hot-rolled",
        ];
        expect(said(&a36, &steel, 0.8), true, &sizes);
        expect(said(&a36, &steel, 1.2), true, &["An infinite life can really be finite"]);
        // A forged surface keeps 0.70 of the strength.
        expect(said(&a36, &steel, 1.40), true, &sizes);
        expect(
            said(&a36, &steel, 1.45),
            false,
            &["read too high: S_e is about 8% lower if machined and 22% if hot-rolled", "would last with a forged surface too"],
        );
        expect(said(&config(handbook_strengths(&aluminium).unwrap()), &aluminium, 0.8), true, &["81 MPa if machined or 77 MPa"]);

        // Typed ones, of a steel that is not on record and of metals without a usual strength.
        let typed = WireFatigueConfig { ultimate_pa: 1000e6, endurance_pa: 480e6, ..a36.clone() };
        let other = WireMaterial { name: "4140".into(), ..steel.clone() };
        // By hand: 4.51 x 1000^-0.265 = 0.723 and 57.7 x 1000^-0.718 = 0.405.
        let parts =
            ["is taken as that of a smooth polished surface", "enter S_e as 347 MPa if machined or 194 MPa if hot-rolled", "this life stands"];
        expect(said(&typed, &other, 0.8), true, &parts);
        let measured = WireFatigueConfig { sn_curve: vec![fx_fea_types::WireSnPoint { cycles: 1e5, amplitude_pa: 600e6 }], ..typed.clone() };
        expect(said(&measured, &other, 0.8), true, &["cuts a long life to half or less", "lower the points of the curve"]);
        // For these the program cannot tell a lowered strength, says so, and asks for no value that it would ask to lower again.
        let parts =
            ["for this metal the program cannot tell", "If it is a polished one's", "lower S_e once, by 28% if machined or 60%", "this life stands"];
        let (text, is_warning) = said(&typed, &aluminium, 0.8);
        assert!(!text.contains("enter S_e as"), "{text}");
        expect((text, is_warning), true, &parts);
        let soft = WireFatigueConfig { ultimate_pa: 200e6, endurance_pa: 90e6, ..a36.clone() };
        for m in [&aluminium, &other] {
            expect(
                said(&soft, m, 0.8),
                true,
                &["Shigley gives no size for a material this soft", "tested with the real surface", "this life stands"],
            );
        }

        // Strengths on record are a polished specimen's for any body.
        expect(said(&a36, &aluminium, 0.8), true, &sizes);
        // A guess is no strength to begin with.
        let guess = WireFatigueConfig { ultimate_pa: 1.4 * 250e6, endurance_pa: 0.5 * (1.4 * 250e6), ..a36 };
        assert_eq!(surface_remark(&guess, &steel, &[("Bar", &steel)], &result(0.8)), None);
    }

    /// Whatever strength it warns about, the value that the warning names ends it, as typed: in whole MPa. So does less.
    #[test]
    fn the_strength_that_the_surface_warning_names_ends_it() {
        let library = |name: &str| builtin_elastic_material(name, None).unwrap();
        let steel = WireMaterial { name: "4140".into(), ..fallback_material() };
        let mut cases: Vec<(WireMaterial, WireFatigueConfig)> =
            ["Steel", "Aluminum", "Titanium"].map(|n| (library(n), config(handbook_strengths(&library(n)).unwrap()))).into();
        // A strength typed over the one on record, and a steel of any strength with S_e from low to more than usual.
        cases.push((library("Steel"), WireFatigueConfig { endurance_pa: 190e6, ..cases[0].1.clone() }));
        for ultimate in [450e6, 700e6, 1000e6, 1400e6, 2000e6] {
            for share in [0.45, 0.48, 0.5, 0.56, 0.65] {
                cases.push((steel.clone(), WireFatigueConfig { ultimate_pa: ultimate, endurance_pa: share * ultimate, ..cases[0].1.clone() }));
            }
        }
        let mut warned = 0;
        for (material, cfg) in &cases {
            let said = |cfg: &WireFatigueConfig| surface_remark(cfg, material, &[("Bar", material)], &result(0.8)).unwrap();
            let (text, is_warning) = said(cfg);
            let Some((_, values)) = text.split_once("enter S_e as ") else {
                assert!(!is_warning, "{text}");
                continue;
            };
            warned += 1;
            for value in values.split(" or ").map(|v| v.split_once(" MPa").unwrap().0.parse::<f64>().unwrap() * 1e6) {
                assert!(value < cfg.endurance_pa, "{text}");
                for se in [value, 0.9 * value] {
                    let (text, is_warning) = said(&WireFatigueConfig { endurance_pa: se, ..cfg.clone() });
                    assert!(!is_warning && text.contains("taken to allow for the surface"), "{} -> {text}", cfg.endurance_pa);
                }
            }
        }
        assert!(warned >= 25, "{warned} of {}", cases.len());
    }

    /// Goodman with 6061-T6 from 0 to 134 MPa: 67 / (1 - 67/310) = 85.5 MPa and 3.2e8 cycles, against 1e8 by the line of
    /// MIL-HDBK-5J. The result says so there, and not where the life is within three times the line's.
    #[test]
    fn a_goodman_life_far_above_the_published_line_is_reported() {
        let aluminium = builtin_elastic_material("Aluminum", None).unwrap();
        let of = config(handbook_strengths(&aluminium).unwrap());
        let remark = |amplitude: f64, mean: f64, life: f64, cfg: &WireFatigueConfig, m: &WireMaterial| {
            let governing = serde_json::json!({
                "position_m": [0.0, 0.0, 0.0], "amplitude_pa": amplitude, "mean_pa": mean, "mean_trace_pa": mean, "equivalent_pa": amplitude,
                "life_at_110_percent_cycles": 1.0
            });
            let governing = Some(serde_json::from_value(governing).unwrap());
            mean_stress_remark(
                cfg,
                &[("Bar", m)],
                &WireFatigueSummary { min_life_cycles: life, governing, life_beyond_cycles: Some(5e8), ..result(0.8) },
            )
        };
        let goodman = |s: f64| assumed_life(handbook_strengths(&aluminium).unwrap(), s / (1.0 - s / 310e6));
        assert!((goodman(67e6) / 3.2e8 - 1.0).abs() < 0.02, "{}", goodman(67e6));
        let said = remark(67e6, 67e6, goodman(67e6), &of, &aluminium).unwrap();
        for part in ["about 3.2 times too long for aluminium 6061-T6", "1.0e8 cycles", "Choose Smith–Watson–Topper"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        // Just below S_e the life is only known to be longer than 5e8.
        assert!(remark(64e6, 64e6, 5e8, &of, &aluminium).unwrap().contains("at least 3.2 times"));
        // At 6e7 cycles of the line 2.6 times is within the limit, and without a mean stress the line is another.
        assert_eq!(remark(70.6e6, 70.6e6, goodman(70.6e6), &of, &aluminium), None);
        assert_eq!(remark(82e6, 0.0, 5e8, &of, &aluminium), None);
        let topper = WireFatigueConfig { mean_stress: WireMeanStressCorrection::SmithWatsonTopper, ..of.clone() };
        assert_eq!(remark(67e6, 67e6, 1.1e8, &topper, &aluminium), None);
        // The line is not that of another aluminium, whose strengths were typed, or of a steel.
        let other = WireFatigueConfig { ultimate_pa: 570e6, endurance_pa: 160e6, ..of.clone() };
        assert_eq!(remark(67e6, 67e6, 5e8, &other, &aluminium), None);
        assert_eq!(remark(67e6, 67e6, 1e9, &of, &fallback_material()), None);
    }

    /// The sizes in the warning are what the study gives with the lower strength typed in: the life at S_e.
    #[test]
    fn the_life_with_the_surface_taken_off_is_shorter_by_what_the_warning_says() {
        for name in ["Steel", "Aluminum", "Titanium"] {
            let h = handbook_strengths(&builtin_elastic_material(name, None).unwrap()).unwrap();
            let PartSurface::Polished(lower) = part_surface(&config(h), [&builtin_elastic_material(name, None).unwrap()]) else { panic!("{name}") };
            for lower_pa in lower {
                let with = assumed_life(&HandbookStrengths { endurance_pa: lower_pa, ..*h }, h.endurance_pa);
                let times = life_overstated(&config(h), lower_pa).unwrap();
                assert!((h.endurance_cycles / with / times - 1.0).abs() < 1e-9, "{name}: {times}");
            }
        }
    }
}
