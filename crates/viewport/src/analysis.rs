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
