//! Surface analysis as a view draws it: the shading mode and the colours it uses.

use cad_values::Vec3;
use solidcraft_color::AnalysisColors;

/// Scientific colourmap for [`AnalysisMode::ScalarField`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScalarPalette {
    /// Perceptually smooth rainbow (Turbo) for stress and displacement.
    #[default]
    Turbo,
    /// Molten blackbody ramp (Inferno) for temperature and heat flux.
    Inferno,
    /// Diverging blue–grey–red (Coolwarm) for signed components and principal stresses.
    Coolwarm,
    /// Colourblind-safe sequential ramp (Viridis).
    Viridis,
    /// Safety factor ramp: red/magenta below `low` (yielding), amber marginal, calm teal/blue safe.
    SafetyFactor,
}

impl ScalarPalette {
    /// Vivid magenta-crimson highlight for over-scale / yielding regions, sRGB 0..1.
    pub const OVER_HIGHLIGHT_RGB: [f32; 3] = [0.98, 0.10, 0.45];
    /// Neutral slate used by iso-clip to dim safe / in-bounds regions, sRGB 0..1.
    pub const ISO_CLIP_RGB: [f32; 3] = [0.34, 0.37, 0.42];
    /// Dark ink used for anti-aliased contour isolines, sRGB 0..1.
    pub const ISOLINE_RGB: [f32; 3] = [0.05, 0.06, 0.08];

    /// Degree-0..5 polynomial RGB coefficients for Turbo (Mikhailov 2019, Apache-2.0).
    const TURBO_COEFFS: [[f32; 3]; 6] = [
        [0.135_721_38, 0.091_402_61, 0.106_673_3],
        [4.615_392_6, 2.194_188_4, 12.641_946],
        [-42.660_32, 4.842_966_6, -60.582_05],
        [132.131_08, -14.185_033, 110.362_77],
        [-152.942_4, 4.277_298_6, -89.903_11],
        [59.286_38, 2.829_566, 27.348_25],
    ];
    /// Inferno (blackbody thermal): deep indigo -> violet -> crimson -> orange -> amber -> pale yellow.
    const INFERNO_STOPS: [[f32; 3]; 6] =
        [[0.08, 0.04, 0.21], [0.36, 0.07, 0.43], [0.71, 0.21, 0.47], [0.93, 0.42, 0.14], [0.99, 0.71, 0.10], [0.99, 1.00, 0.64]];
    /// Coolwarm (diverging): deep blue -> sky blue -> neutral silver -> salmon -> crimson.
    const COOLWARM_STOPS: [[f32; 3]; 6] =
        [[0.15, 0.28, 0.66], [0.39, 0.57, 0.89], [0.78, 0.82, 0.88], [0.91, 0.84, 0.80], [0.91, 0.49, 0.38], [0.71, 0.09, 0.17]];
    /// Viridis (colourblind-safe sequential).
    const VIRIDIS_STOPS: [[f32; 3]; 6] =
        [[0.27, 0.01, 0.33], [0.25, 0.27, 0.53], [0.16, 0.47, 0.56], [0.13, 0.66, 0.52], [0.48, 0.82, 0.32], [0.99, 0.91, 0.15]];
    /// SafetyFactor: red-orange failing -> amber marginal -> teal -> cool slate-blue safe.
    const SAFETY_STOPS: [[f32; 3]; 6] =
        [[0.92, 0.16, 0.22], [0.95, 0.52, 0.14], [0.95, 0.78, 0.20], [0.22, 0.72, 0.56], [0.19, 0.58, 0.68], [0.26, 0.43, 0.64]];

    /// Shader palette identifier encoded in `u.ana.w`.
    #[must_use]
    pub const fn shader_id(self) -> f32 {
        match self {
            ScalarPalette::Turbo => 0.0,
            ScalarPalette::Inferno => 1.0,
            ScalarPalette::Coolwarm => 2.0,
            ScalarPalette::Viridis => 3.0,
            ScalarPalette::SafetyFactor => 4.0,
        }
    }

    /// Decode a `u.ana.w` shader palette identifier with the same threshold bands the shader uses.
    #[must_use]
    pub const fn from_shader_id(id: f32) -> Self {
        if id < 0.5 {
            ScalarPalette::Turbo
        } else if id < 1.5 {
            ScalarPalette::Inferno
        } else if id < 2.5 {
            ScalarPalette::Coolwarm
        } else if id < 3.5 {
            ScalarPalette::Viridis
        } else {
            ScalarPalette::SafetyFactor
        }
    }

    /// Six RGB vectors uploaded into `u.ana_c[0..6]` for the viewport shader:
    /// degree-0..5 polynomial coefficients for [`ScalarPalette::Turbo`], or six evenly spaced
    /// piecewise-linear sRGB stops for the other palettes.
    #[must_use]
    pub const fn shader_stops(self) -> [[f32; 3]; 6] {
        match self {
            ScalarPalette::Turbo => Self::TURBO_COEFFS,
            ScalarPalette::Inferno => Self::INFERNO_STOPS,
            ScalarPalette::Coolwarm => Self::COOLWARM_STOPS,
            ScalarPalette::Viridis => Self::VIRIDIS_STOPS,
            ScalarPalette::SafetyFactor => Self::SAFETY_STOPS,
        }
    }

    /// Evaluate `self` at `t` in `[0, 1]` (clamped; non-finite reads 0), sRGB 0..1, matching
    /// the GPU shader's `fea_palette`.
    #[must_use]
    pub fn rgb(self, t: f32) -> [f32; 3] {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        let [c0, c1, c2, c3, c4, c5] = self.shader_stops();
        if matches!(self, ScalarPalette::Turbo) {
            return [0, 1, 2].map(|k| {
                let v = c0[k] + (c1[k] + (c2[k] + (c3[k] + (c4[k] + c5[k] * t) * t) * t) * t) * t;
                v.clamp(0.0, 1.0)
            });
        }
        let s = t * 5.0;
        let (a, b, f) = if s < 1.0 {
            (c0, c1, s)
        } else if s < 2.0 {
            (c1, c2, s - 1.0)
        } else if s < 3.0 {
            (c2, c3, s - 2.0)
        } else if s < 4.0 {
            (c3, c4, s - 3.0)
        } else {
            (c4, c5, s - 4.0)
        };
        [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * f)
    }
}

/// A way of shading the model's faces to judge their shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnalysisMode {
    /// Reflected stripes: `stripes` across the view, reflections of light bars along
    /// `direction` (world; +Z stands them upright around the viewer), each white for `width` of
    /// its period (0.05 to 0.95; 0.5 is half white, half black).
    Zebra { stripes: f64, direction: Vec3, width: f64 },
    /// Faces by draft angle (degrees) to `pull`.
    Draft { pull: Vec3, angle: f64 },
    /// Downward-facing surfaces steeper than `angle` from vertical, in degrees.
    /// The build plate is at `plate_level` along the unit build direction in world space.
    Overhang { direction: Vec3, angle: f64, plate_level: Option<f64> },
    /// Colour by curvature, reaching the tight end at 1 / `radius`.
    Curvature { radius: f64 },
    /// Mirror finish reflecting a studio.
    Environment,
    /// Reachable along `dir` (facing it, nothing above) or blocked.
    Access { dir: Vec3 },
    /// Colour by a value given at each mesh vertex ([`crate::SceneMesh::values`]: a measured
    /// curvature, say), on the curvature colours' ramp from `low` (flat's colour) through the
    /// middle to `high` (tight's): with `low = -high`, zero is the middle colour, so a signed map
    /// reads its sign at a glance. A mesh without values is coloured as [`Self::Curvature`] does
    /// at a radius of 1 mm.
    Values { low: f64, high: f64 },
    /// Thickness Analysis: per-vertex negated thickness on the curvature ramp from `low`
    /// (`-thick_end`) to `high` (`-min`), with values above `high` (thinner than `min`) clipped
    /// to hatched black, values below `low` (thicker than `max`) clipped to hatched white when
    /// `clip_low` is true, and in-range points left in the body's own shading when `focus` is
    /// true. Triangles without values (unmeasured or excluded by `edge_margin`) draw in the
    /// body's own colour.
    Thickness { low: f64, high: f64, clip_low: bool, focus: bool },
    /// Per-pixel scientific scalar-field contour (used by FEA results): triangles with vertex
    /// values shade smoothly on `palette` over `[low, high]` with optional discrete `bands`,
    /// anti-aliased `isolines`, `over_highlight` for out-of-range/yielding regions, and
    /// `iso_clip` dimming safe regions to neutral slate. Triangles without values keep normal shading.
    ScalarField { low: f64, high: f64, palette: ScalarPalette, bands: u32, isolines: u32, over_highlight: bool, iso_clip: bool },
}

/// A surface analysis shading a picture: the mode and its colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneAnalysis {
    pub mode: AnalysisMode,
    pub colors: AnalysisColors,
}

#[cfg(test)]
mod tests {
    use super::ScalarPalette;

    #[test]
    fn scalar_palette_shader_ids_and_stops_round_trip_cleanly() {
        let all = [ScalarPalette::Turbo, ScalarPalette::Inferno, ScalarPalette::Coolwarm, ScalarPalette::Viridis, ScalarPalette::SafetyFactor];
        for palette in all {
            assert_eq!(ScalarPalette::from_shader_id(palette.shader_id()), palette);
            let stops = palette.shader_stops();
            for rgb in stops {
                assert!(rgb.iter().all(|v| v.is_finite()), "{palette:?} stop not finite: {rgb:?}");
                if palette != ScalarPalette::Turbo {
                    assert!(rgb.iter().all(|v| (0.0..=1.0).contains(v)), "{palette:?} stop out of range: {rgb:?}");
                }
            }
            for t in [f32::NAN, f32::NEG_INFINITY, -1.0, 0.0, 0.2, 0.5, 0.8, 1.0, 2.0, f32::INFINITY] {
                let rgb = palette.rgb(t);
                assert!(rgb.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{palette:?} at {t}: {rgb:?}");
            }
        }
        // NaN takes the non-Turbo branch, matching WGSL `pid < 0.5` evaluating to false on NaN.
        assert_eq!(ScalarPalette::from_shader_id(f32::NAN), ScalarPalette::SafetyFactor);
        for accent in [ScalarPalette::OVER_HIGHLIGHT_RGB, ScalarPalette::ISO_CLIP_RGB, ScalarPalette::ISOLINE_RGB] {
            assert!(accent.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
    }
}
