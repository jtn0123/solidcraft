//! Fatigue strengths this program can name a source for, and what a result says about where its strengths
//! came from.
//!
//! Nothing here is stored in a study: a configuration whose three numbers equal a table entry came from
//! it, and typing over any of them ends that. A material without an entry gets no strengths at all.

use fx_fea_types::{WireFatigueConfig, WireMaterial};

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
    },
    HandbookStrengths {
        materials: ["Aluminum 6061-T6", "Aluminum"],
        yield_pa: 276e6,
        alloy: "aluminium 6061-T6",
        ultimate_pa: 310e6,
        endurance_pa: 82e6,
        endurance_cycles: 5e8,
        source: "S_ut from MIL-HDBK-5J; S_e from ASM Metals Handbook vol. 2, times 0.85 for axial load",
    },
    HandbookStrengths {
        materials: ["Titanium Ti-6Al-4V", "Titanium"],
        yield_pa: 880e6,
        alloy: "annealed Ti-6Al-4V bar",
        ultimate_pa: 945e6,
        endurance_pa: 283e6,
        endurance_cycles: 1e7,
        source: "MIL-HDBK-5J",
    },
];

/// How much less than a smooth polished specimen a real surface carries: Marin surface factors for
/// steels of 400 to 950 MPa (Shigley, Mechanical Engineering Design, Table 6-2: machined
/// `4.51 S_ut^-0.265`, as-forged `272 S_ut^-0.995`, MPa).
pub const SURFACE_NOTE: &str = "They hold for a smooth polished specimen: a machined surface has about 10 to 30% less, a rough forged or cast one 30 \
to 70% less (Shigley's Marin factors, for steel)";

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

/// The [`StrengthOrigin`] of `config`. `None`: they were typed in. `materials`: what the bodies are solved
/// with and the study's own material, from which the guess was made whatever the bodies were solved with.
#[must_use]
pub fn strength_origin<'a>(config: &WireFatigueConfig, materials: impl IntoIterator<Item = &'a WireMaterial>) -> Option<StrengthOrigin> {
    let entry = HANDBOOK.iter().find(|h| {
        same(config.ultimate_pa, h.ultimate_pa) && same(config.endurance_pa, h.endurance_pa) && same(config.endurance_cycles, h.endurance_cycles)
    });
    if let Some(h) = entry {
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
                "Fatigue strengths filled in for {}: S_ut {:.0} MPa, S_e {:.0} MPa at {:.0e} cycles ({}). {SURFACE_NOTE}",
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

fn old_guess_text() -> String {
    "Fatigue: S_ut and S_e are a guess that older versions of this program filled in, not data. Enter handbook or measured values".into()
}

#[cfg(test)]
mod tests {
    use cad_geom::det;

    use super::*;
    use crate::cad_material::{builtin_elastic_material, fallback_material};

    fn config(h: &HandbookStrengths) -> WireFatigueConfig {
        WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: h.ultimate_pa,
            endurance_pa: h.endurance_pa,
            endurance_cycles: h.endurance_cycles,
            design_cycles: 1e6,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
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
        for part in ["6061-T6", "310 MPa", "82 MPa at 5e8 cycles", "MIL-HDBK-5J", "polished", "10 to 30% less", "Shigley"] {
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

    /// Shigley's surface factors at the ends of the steels the note speaks of.
    #[test]
    fn the_surface_note_gives_the_size_of_the_marin_factors() {
        let machined = |s: f64| 1.0 - 4.51 * det::powf(s, -0.265);
        let forged = |s: f64| 1.0 - 272.0 * det::powf(s, -0.995);
        assert!((0.05..0.12).contains(&machined(400.0)) && (0.24..0.31).contains(&machined(950.0)), "{} {}", machined(400.0), machined(950.0));
        assert!((0.27..0.33).contains(&forged(400.0)) && (0.67..0.73).contains(&forged(950.0)), "{} {}", forged(400.0), forged(950.0));
    }
}
