//! Physical unit and arithmetic expression parser for FEA input fields.
//!
//! Clean-room, zero-extra-dependency, `wasm32`-clean, panic-free recursive-descent parser for
//! `egui::DragValue::custom_parser` across the Simulation panel. Evaluates bare numbers,
//! arithmetic expressions (`+`, `-`, `*`, `/`, `^`, unary `+`/`-`, parentheses, scientific
//! notation, `pi`), physical unit suffixes with dimensional checking, and falls back cleanly to
//! [`solidcraft_engine::doc::Document::eval`] for SolidCraft user parameters on [`FeaUnit::Mm`]
//! and [`FeaUnit::Scalar`] fields.

use std::f64::consts::{LN_2, PI, SQRT_2, TAU};

/// Target physical unit of an FEA panel numeric input field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeaUnit {
    /// Length in millimetres (`mm`).
    Mm,
    /// Length in metres (`m`).
    LengthM,
    /// Force in newtons (`N`).
    ForceN,
    /// Moment / torque in newton-metres (`N·m`).
    MomentNm,
    /// Pressure or stress in megapascals (`MPa`).
    PressureMPa,
    /// Pressure in pascals (`Pa`).
    PressurePa,
    /// Elastic / hardening modulus in gigapascals (`GPa`).
    ModulusGPa,
    /// Absolute temperature in degrees Celsius (`°C`).
    TempC,
    /// Temperature difference / span in degrees Celsius / kelvin (`Δ°C` / `K`).
    TempDeltaC,
    /// Frequency in hertz (`Hz`).
    FreqHz,
    /// Rotational speed in revolutions per minute (`rpm`).
    Rpm,
    /// Velocity in metres per second (`m/s`).
    VelocityMs,
    /// Acceleration in metres per second squared (`m/s²`).
    AccelerationMs2,
    /// Time in seconds (`s`).
    TimeS,
    /// Time in milliseconds (`ms`).
    TimeMs,
    /// Surface heat flux in kilowatts per square metre (`kW/m²`).
    HeatFluxKwM2,
    /// Volumetric heat generation in kilowatts per cubic metre (`kW/m³`).
    HeatGenKwM3,
    /// Convection film coefficient in watts per square metre-kelvin (`W/(m²·K)`).
    ConvectionWm2K,
    /// Power in watts (`W`).
    PowerW,
    /// Thermal conductivity in watts per metre-kelvin (`W/(m·K)`).
    ConductivityWmK,
    /// Specific heat capacity in joules per kilogram-kelvin (`J/(kg·K)`).
    SpecificHeat,
    /// Mass density in kilograms per cubic metre (`kg/m³`).
    DensityKgM3,
    /// Dynamic viscosity in pascal-seconds (`Pa·s`).
    ViscosityPaS,
    /// Percentage (`0..=100` scale, e.g. `50%` -> `50.0`).
    Percent,
    /// Dimensionless scalar (e.g. Poisson's ratio, damping ratio, load factor).
    Scalar,
}

/// Guard against hostile deeply nested parentheses overflowing the stack.
const MAX_RECURSION_DEPTH: usize = 64;
/// Guard against oversized hostile input strings stalling the UI thread.
const MAX_INPUT_BYTES: usize = 1024;

/// Exact NIST pound-force in newtons (`0.45359237 kg * 9.80665 m/s²`).
const LBF_N: f64 = 4.448_221_615_260_5;
/// Exact pound-force per square inch in pascals (`LBF_N / (0.0254^2)`).
const PSI_PA: f64 = 6_894.757_293_168_361;
/// Exact foot-pound-force in newton-metres (`LBF_N * 0.3048`).
const LBF_FT_NM: f64 = 1.355_817_948_331_400_4;
/// Exact inch-pound-force in newton-metres (`LBF_N * 0.0254`).
const LBF_IN_NM: f64 = 0.112_984_829_027_616_7;

/// SI base dimension exponents: `[mass kg, length m, time s, temperature K]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Dim {
    m: i8,
    l: i8,
    t: i8,
    k: i8,
}

impl Dim {
    const ZERO: Self = Self { m: 0, l: 0, t: 0, k: 0 };
    const LENGTH: Self = Self { m: 0, l: 1, t: 0, k: 0 };
    const TIME: Self = Self { m: 0, l: 0, t: 1, k: 0 };
    const TEMP: Self = Self { m: 0, l: 0, t: 0, k: 1 };
    const FREQ: Self = Self { m: 0, l: 0, t: -1, k: 0 };
    const VELOCITY: Self = Self { m: 0, l: 1, t: -1, k: 0 };
    const FORCE: Self = Self { m: 1, l: 1, t: -2, k: 0 };
    const MOMENT: Self = Self { m: 1, l: 2, t: -2, k: 0 };
    const PRESSURE: Self = Self { m: 1, l: -1, t: -2, k: 0 };
    const POWER: Self = Self { m: 1, l: 2, t: -3, k: 0 };
    const HEAT_FLUX: Self = Self { m: 1, l: 0, t: -3, k: 0 };
    const HEAT_GEN: Self = Self { m: 1, l: -1, t: -3, k: 0 };
    const CONVECTION: Self = Self { m: 1, l: 0, t: -3, k: -1 };
    const CONDUCTIVITY: Self = Self { m: 1, l: 1, t: -3, k: -1 };
    const SPECIFIC_HEAT: Self = Self { m: 0, l: 2, t: -2, k: -1 };
    const DENSITY: Self = Self { m: 1, l: -3, t: 0, k: 0 };
    const ACCELERATION: Self = Self { m: 0, l: 1, t: -2, k: 0 };
    const VISCOSITY: Self = Self { m: 1, l: -1, t: -1, k: 0 };

    fn is_zero(self) -> bool {
        self == Self::ZERO
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        Some(Self { m: self.m.checked_add(rhs.m)?, l: self.l.checked_add(rhs.l)?, t: self.t.checked_add(rhs.t)?, k: self.k.checked_add(rhs.k)? })
    }

    fn div(self, rhs: Self) -> Option<Self> {
        Some(Self { m: self.m.checked_sub(rhs.m)?, l: self.l.checked_sub(rhs.l)?, t: self.t.checked_sub(rhs.t)?, k: self.k.checked_sub(rhs.k)? })
    }

    fn powi(self, exp: i32) -> Option<Self> {
        let scale = |d: i8| i32::from(d).checked_mul(exp).and_then(|v| i8::try_from(v).ok());
        Some(Self { m: scale(self.m)?, l: scale(self.l)?, t: scale(self.t)?, k: scale(self.k)? })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TempScale {
    Celsius,
    Kelvin,
    Fahrenheit,
}

impl TempScale {
    fn to_abs_c(self, value: f64) -> f64 {
        match self {
            Self::Celsius => value,
            Self::Kelvin => value - 273.15,
            Self::Fahrenheit => (value - 32.0) * (5.0 / 9.0),
        }
    }

    fn to_delta_k(self, value: f64) -> f64 {
        match self {
            Self::Celsius | Self::Kelvin => value,
            Self::Fahrenheit => value * (5.0 / 9.0),
        }
    }

    /// Absolute thermodynamic temperature in kelvin, used to take differences between scales.
    fn to_kelvin(self, value: f64) -> f64 {
        match self {
            Self::Celsius => value + 273.15,
            Self::Kelvin => value,
            Self::Fahrenheit => (value - 32.0) * (5.0 / 9.0) + 273.15,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum UnitSpec {
    Linear { scale_to_si: f64, dim: Dim },
    Temp(TempScale),
    Percent,
}

const UNITS: &[(&str, UnitSpec)] = &[
    // Length (SI: m)
    ("mm", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::LENGTH }),
    ("cm", UnitSpec::Linear { scale_to_si: 1e-2, dim: Dim::LENGTH }),
    ("km", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::LENGTH }),
    ("m", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::LENGTH }),
    ("um", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::LENGTH }),
    ("µm", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::LENGTH }),
    ("μm", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::LENGTH }),
    ("in", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::LENGTH }),
    ("inch", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::LENGTH }),
    ("inches", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::LENGTH }),
    ("\"", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::LENGTH }),
    ("″", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::LENGTH }),
    ("ft", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::LENGTH }),
    ("foot", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::LENGTH }),
    ("feet", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::LENGTH }),
    ("'", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::LENGTH }),
    ("′", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::LENGTH }),
    ("mil", UnitSpec::Linear { scale_to_si: 2.54e-5, dim: Dim::LENGTH }),
    ("thou", UnitSpec::Linear { scale_to_si: 2.54e-5, dim: Dim::LENGTH }),
    // Force (SI: N)
    ("N", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::FORCE }),
    ("mN", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::FORCE }),
    ("kN", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::FORCE }),
    ("MN", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::FORCE }),
    ("lbf", UnitSpec::Linear { scale_to_si: LBF_N, dim: Dim::FORCE }),
    ("kip", UnitSpec::Linear { scale_to_si: LBF_N * 1e3, dim: Dim::FORCE }),
    ("kips", UnitSpec::Linear { scale_to_si: LBF_N * 1e3, dim: Dim::FORCE }),
    ("kgf", UnitSpec::Linear { scale_to_si: 9.806_65, dim: Dim::FORCE }),
    ("ozf", UnitSpec::Linear { scale_to_si: LBF_N / 16.0, dim: Dim::FORCE }),
    // Moment / torque (SI: N·m)
    ("N*m", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::MOMENT }),
    ("Nm", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::MOMENT }),
    ("N·m", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::MOMENT }),
    ("N-m", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::MOMENT }),
    ("kN*m", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::MOMENT }),
    ("kNm", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::MOMENT }),
    ("kN·m", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::MOMENT }),
    ("kN-m", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::MOMENT }),
    ("N*mm", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::MOMENT }),
    ("Nmm", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::MOMENT }),
    ("N·mm", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::MOMENT }),
    ("N-mm", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::MOMENT }),
    ("lbf*ft", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("lbf-ft", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("lbf·ft", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("ft-lbf", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("ft*lbf", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("ft·lbf", UnitSpec::Linear { scale_to_si: LBF_FT_NM, dim: Dim::MOMENT }),
    ("lbf*in", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    ("lbf-in", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    ("lbf·in", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    ("in-lbf", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    ("in*lbf", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    ("in·lbf", UnitSpec::Linear { scale_to_si: LBF_IN_NM, dim: Dim::MOMENT }),
    // Pressure / stress / modulus (SI: Pa)
    ("Pa", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::PRESSURE }),
    ("kPa", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::PRESSURE }),
    ("MPa", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::PRESSURE }),
    ("GPa", UnitSpec::Linear { scale_to_si: 1e9, dim: Dim::PRESSURE }),
    ("psi", UnitSpec::Linear { scale_to_si: PSI_PA, dim: Dim::PRESSURE }),
    ("ksi", UnitSpec::Linear { scale_to_si: PSI_PA * 1e3, dim: Dim::PRESSURE }),
    ("Msi", UnitSpec::Linear { scale_to_si: PSI_PA * 1e6, dim: Dim::PRESSURE }),
    ("bar", UnitSpec::Linear { scale_to_si: 1e5, dim: Dim::PRESSURE }),
    ("mbar", UnitSpec::Linear { scale_to_si: 1e2, dim: Dim::PRESSURE }),
    ("atm", UnitSpec::Linear { scale_to_si: 101_325.0, dim: Dim::PRESSURE }),
    // Temperature
    ("C", UnitSpec::Temp(TempScale::Celsius)),
    ("°C", UnitSpec::Temp(TempScale::Celsius)),
    ("degC", UnitSpec::Temp(TempScale::Celsius)),
    ("K", UnitSpec::Temp(TempScale::Kelvin)),
    ("F", UnitSpec::Temp(TempScale::Fahrenheit)),
    ("°F", UnitSpec::Temp(TempScale::Fahrenheit)),
    ("degF", UnitSpec::Temp(TempScale::Fahrenheit)),
    // Frequency / angular speed (SI canonical: Hz = rev/s)
    ("Hz", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::FREQ }),
    ("kHz", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::FREQ }),
    ("MHz", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::FREQ }),
    ("rpm", UnitSpec::Linear { scale_to_si: 1.0 / 60.0, dim: Dim::FREQ }),
    ("RPM", UnitSpec::Linear { scale_to_si: 1.0 / 60.0, dim: Dim::FREQ }),
    ("rad/s", UnitSpec::Linear { scale_to_si: 1.0 / TAU, dim: Dim::FREQ }),
    // Velocity (SI: m/s)
    ("m/s", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::VELOCITY }),
    ("mm/s", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::VELOCITY }),
    ("cm/s", UnitSpec::Linear { scale_to_si: 1e-2, dim: Dim::VELOCITY }),
    ("km/h", UnitSpec::Linear { scale_to_si: 1000.0 / 3600.0, dim: Dim::VELOCITY }),
    ("kph", UnitSpec::Linear { scale_to_si: 1000.0 / 3600.0, dim: Dim::VELOCITY }),
    ("mph", UnitSpec::Linear { scale_to_si: 1609.344 / 3600.0, dim: Dim::VELOCITY }),
    ("ft/s", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::VELOCITY }),
    ("fps", UnitSpec::Linear { scale_to_si: 0.3048, dim: Dim::VELOCITY }),
    ("in/s", UnitSpec::Linear { scale_to_si: 0.0254, dim: Dim::VELOCITY }),
    // Time (SI: s)
    ("s", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::TIME }),
    ("sec", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::TIME }),
    ("ms", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::TIME }),
    ("us", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::TIME }),
    ("µs", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::TIME }),
    ("μs", UnitSpec::Linear { scale_to_si: 1e-6, dim: Dim::TIME }),
    ("min", UnitSpec::Linear { scale_to_si: 60.0, dim: Dim::TIME }),
    ("hr", UnitSpec::Linear { scale_to_si: 3600.0, dim: Dim::TIME }),
    ("h", UnitSpec::Linear { scale_to_si: 3600.0, dim: Dim::TIME }),
    // Power (SI: W)
    ("W", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::POWER }),
    ("kW", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::POWER }),
    ("mW", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::POWER }),
    ("MW", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::POWER }),
    // Heat flux (SI: W/m²)
    ("W/m2", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_FLUX }),
    ("W/m²", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_FLUX }),
    ("W/m^2", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_FLUX }),
    ("kW/m2", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_FLUX }),
    ("kW/m²", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_FLUX }),
    ("kW/m^2", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_FLUX }),
    ("MW/m2", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_FLUX }),
    ("MW/m²", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_FLUX }),
    ("MW/m^2", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_FLUX }),
    // Volumetric heat generation (SI: W/m³)
    ("W/m3", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_GEN }),
    ("W/m³", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_GEN }),
    ("W/m^3", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::HEAT_GEN }),
    ("kW/m3", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_GEN }),
    ("kW/m³", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_GEN }),
    ("kW/m^3", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::HEAT_GEN }),
    ("MW/m3", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_GEN }),
    ("MW/m³", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_GEN }),
    ("MW/m^3", UnitSpec::Linear { scale_to_si: 1e6, dim: Dim::HEAT_GEN }),
    // Convection film coefficient (SI: W/(m²·K))
    ("W/m2K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/m²K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/m2-K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/m²-K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m2*K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m²*K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m2·K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m²·K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m^2*K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("W/(m^2·K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONVECTION }),
    ("kW/m2K", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    ("kW/m²K", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    ("kW/(m2*K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    ("kW/(m²*K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    ("kW/(m2·K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    ("kW/(m²·K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONVECTION }),
    // Thermal conductivity (SI: W/(m·K))
    ("W/mK", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONDUCTIVITY }),
    ("W/m-K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONDUCTIVITY }),
    ("W/(m*K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONDUCTIVITY }),
    ("W/(m·K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONDUCTIVITY }),
    ("W/(m-K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::CONDUCTIVITY }),
    ("kW/mK", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONDUCTIVITY }),
    ("kW/(m*K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONDUCTIVITY }),
    ("kW/(m·K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::CONDUCTIVITY }),
    // Specific heat capacity (SI: J/(kg·K))
    ("J/kgK", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::SPECIFIC_HEAT }),
    ("J/kg-K", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::SPECIFIC_HEAT }),
    ("J/(kg*K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::SPECIFIC_HEAT }),
    ("J/(kg·K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::SPECIFIC_HEAT }),
    ("J/(kg-K)", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::SPECIFIC_HEAT }),
    ("kJ/kgK", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::SPECIFIC_HEAT }),
    ("kJ/(kg*K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::SPECIFIC_HEAT }),
    ("kJ/(kg·K)", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::SPECIFIC_HEAT }),
    // Mass density (SI: kg/m³)
    ("kg/m3", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::DENSITY }),
    ("kg/m³", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::DENSITY }),
    ("kg/m^3", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::DENSITY }),
    ("g/cm3", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::DENSITY }),
    ("g/cm³", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::DENSITY }),
    ("g/cm^3", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::DENSITY }),
    ("g/cc", UnitSpec::Linear { scale_to_si: 1e3, dim: Dim::DENSITY }),
    ("lb/in3", UnitSpec::Linear { scale_to_si: 27_679.904_71, dim: Dim::DENSITY }),
    ("lb/in³", UnitSpec::Linear { scale_to_si: 27_679.904_71, dim: Dim::DENSITY }),
    ("lbm/in3", UnitSpec::Linear { scale_to_si: 27_679.904_71, dim: Dim::DENSITY }),
    ("lbm/in³", UnitSpec::Linear { scale_to_si: 27_679.904_71, dim: Dim::DENSITY }),
    ("lb/ft3", UnitSpec::Linear { scale_to_si: 16.018_463_37, dim: Dim::DENSITY }),
    ("lb/ft³", UnitSpec::Linear { scale_to_si: 16.018_463_37, dim: Dim::DENSITY }),
    ("lbm/ft3", UnitSpec::Linear { scale_to_si: 16.018_463_37, dim: Dim::DENSITY }),
    ("lbm/ft³", UnitSpec::Linear { scale_to_si: 16.018_463_37, dim: Dim::DENSITY }),
    // Acceleration (SI: m/s²)
    ("m/s2", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::ACCELERATION }),
    ("m/s²", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::ACCELERATION }),
    ("m/s^2", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::ACCELERATION }),
    // Dynamic viscosity (SI: Pa·s)
    ("Pa·s", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::VISCOSITY }),
    ("Pa*s", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::VISCOSITY }),
    ("Pa-s", UnitSpec::Linear { scale_to_si: 1.0, dim: Dim::VISCOSITY }),
    ("mPa·s", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::VISCOSITY }),
    ("mPa*s", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::VISCOSITY }),
    ("mPa-s", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::VISCOSITY }),
    ("cP", UnitSpec::Linear { scale_to_si: 1e-3, dim: Dim::VISCOSITY }),
    // Dimensionless percentage
    ("%", UnitSpec::Percent),
];

/// Evaluated expression value with dimensional provenance.
#[derive(Debug, Clone, Copy)]
enum Qty {
    /// Bare number with no unit annotation; adopts the target field's native unit.
    Bare(f64),
    /// Dimensionless ratio produced by `%` or by cancelling physical units (e.g. `10 mm / 2 mm`).
    Ratio(f64),
    /// Linear physical quantity stored in base SI units.
    Linear { si: f64, dim: Dim },
    /// Temperature retaining its scale so absolute (`TempC`) and delta (`TempDeltaC`) are exact.
    Temp { value: f64, scale: TempScale },
}

impl Qty {
    fn is_finite(self) -> bool {
        match self {
            Self::Bare(v) | Self::Ratio(v) | Self::Linear { si: v, .. } | Self::Temp { value: v, .. } => v.is_finite(),
        }
    }

    fn neg(self) -> Self {
        match self {
            Self::Bare(v) => Self::Bare(-v),
            Self::Ratio(v) => Self::Ratio(-v),
            Self::Linear { si, dim } => Self::Linear { si: -si, dim },
            Self::Temp { value, scale } => Self::Temp { value: -value, scale },
        }
    }

    fn as_linear_for_mul_div(self) -> (f64, Dim, bool) {
        match self {
            Self::Bare(v) => (v, Dim::ZERO, true),
            Self::Ratio(v) => (v, Dim::ZERO, false),
            Self::Linear { si, dim } => (si, dim, false),
            Self::Temp { value, scale } => (scale.to_delta_k(value), Dim::TEMP, false),
        }
    }

    /// Adds two quantities of the same kind. Two absolute temperatures never add (`20 °C + 20 °C`
    /// has no meaning), so they are rejected rather than silently summed.
    fn add(self, rhs: Self) -> Option<Self> {
        let out = match (self, rhs) {
            (Self::Bare(a), Self::Bare(b)) => Self::Bare(a + b),
            (Self::Ratio(a), Self::Ratio(b)) => Self::Ratio(a + b),
            (Self::Linear { si: a, dim: d1 }, Self::Linear { si: b, dim: d2 }) if d1 == d2 => Self::Linear { si: a + b, dim: d1 },
            _ => return None,
        };
        out.is_finite().then_some(out)
    }

    /// Subtracts `rhs`. Two absolute temperatures subtract to a temperature difference in kelvin,
    /// so `100 F - 50 F` is a 27.78 K span rather than the absolute temperature 10 °C.
    fn sub(self, rhs: Self) -> Option<Self> {
        if let (Self::Temp { value: a, scale: s1 }, Self::Temp { value: b, scale: s2 }) = (self, rhs) {
            // Kelvin mixed with °C/°F is ambiguous (`100 C - 5 K` likely means a 5 K step, not
            // 5 kelvin absolute): refuse rather than guess. `100 F - 0 C` is two absolutes: fine.
            if s1 != s2 && (s1 == TempScale::Kelvin || s2 == TempScale::Kelvin) {
                return None;
            }
            let delta = s1.to_kelvin(a) - s2.to_kelvin(b);
            let out = Self::Linear { si: delta, dim: Dim::TEMP };
            return out.is_finite().then_some(out);
        }
        self.add(rhs.neg())
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        let out = match (self, rhs) {
            (Self::Bare(a), Self::Bare(b)) => Self::Bare(a * b),
            (Self::Temp { value, scale }, Self::Bare(k) | Self::Ratio(k)) | (Self::Bare(k) | Self::Ratio(k), Self::Temp { value, scale }) => {
                Self::Temp { value: value * k, scale }
            }
            (a, b) => {
                let (va, da, _) = a.as_linear_for_mul_div();
                let (vb, db, _) = b.as_linear_for_mul_div();
                let dim = da.mul(db)?;
                let si = va * vb;
                if dim.is_zero() { Self::Ratio(si) } else { Self::Linear { si, dim } }
            }
        };
        out.is_finite().then_some(out)
    }

    fn div(self, rhs: Self) -> Option<Self> {
        let out = match (self, rhs) {
            (Self::Bare(a), Self::Bare(b)) => {
                if b == 0.0 {
                    return None;
                }
                Self::Bare(a / b)
            }
            (Self::Temp { value, scale }, Self::Bare(k) | Self::Ratio(k)) => {
                if k == 0.0 {
                    return None;
                }
                Self::Temp { value: value / k, scale }
            }
            (a, b) => {
                let (va, da, _) = a.as_linear_for_mul_div();
                let (vb, db, _) = b.as_linear_for_mul_div();
                if vb == 0.0 {
                    return None;
                }
                let dim = da.div(db)?;
                let si = va / vb;
                if dim.is_zero() { Self::Ratio(si) } else { Self::Linear { si, dim } }
            }
        };
        out.is_finite().then_some(out)
    }

    fn pow(self, rhs: Self) -> Option<Self> {
        let exp = match rhs {
            Self::Bare(e) | Self::Ratio(e) if e.is_finite() => e,
            _ => return None,
        };
        let out = match self {
            Self::Bare(base) => Self::Bare(pow_f64(base, exp)?),
            Self::Ratio(base) => Self::Ratio(pow_f64(base, exp)?),
            Self::Linear { si, dim } => {
                if exp.fract() != 0.0 || !(-12.0..=12.0).contains(&exp) {
                    return None;
                }
                let n = exp as i32;
                let next_dim = dim.powi(n)?;
                let val = pow_int(si, n);
                if next_dim.is_zero() { Self::Ratio(val) } else { Self::Linear { si: val, dim: next_dim } }
            }
            Self::Temp { .. } => return None,
        };
        out.is_finite().then_some(out)
    }
}

/// Deterministic integer power using binary exponentiation (no platform libm call).
fn pow_int(base: f64, exp: i32) -> f64 {
    if exp == 0 {
        return 1.0;
    }
    let mut b = base;
    let mut e = exp.unsigned_abs();
    let mut acc = 1.0;
    while e > 0 {
        if (e & 1) == 1 {
            acc *= b;
        }
        e >>= 1;
        if e > 0 {
            b *= b;
        }
    }
    if exp < 0 { 1.0 / acc } else { acc }
}

/// Deterministic natural logarithm on `x > 0` (no platform libm call).
fn det_ln(mut x: f64) -> Option<f64> {
    if !x.is_finite() || x <= 0.0 {
        return None;
    }
    let mut k: i32 = 0;
    if x < 2.225_073_858_507_201_4e-308 {
        // Normalize subnormal inputs by scaling up by 2^54.
        x *= 18_014_398_509_481_984.0;
        k -= 54;
    }
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    k += exp_bits - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    if m > SQRT_2 {
        m *= 0.5;
        k += 1;
    }
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let mut term = u;
    let mut sum = u;
    for denom in [3.0, 5.0, 7.0, 9.0, 11.0, 13.0, 15.0, 17.0, 19.0] {
        term *= u2;
        sum += term / denom;
    }
    Some(f64::from(k) * LN_2 + 2.0 * sum)
}

/// Deterministic exponential `e^y` (no platform libm call).
fn det_exp(y: f64) -> Option<f64> {
    if !y.is_finite() || y > 709.78 {
        return None;
    }
    if y < -745.0 {
        return Some(0.0);
    }
    let k = (y / LN_2).round() as i32;
    let r = y - f64::from(k) * LN_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1..=16 {
        term *= r / f64::from(i);
        sum += term;
    }
    // Split `k` so `2^k` stays in normal f64 range even near the exponent limits.
    let half = k / 2;
    let scaled = sum * pow_int(2.0, half) * pow_int(2.0, k - half);
    scaled.is_finite().then_some(scaled)
}

/// Deterministic real power `base^exp` (no platform libm call).
fn pow_f64(base: f64, exp: f64) -> Option<f64> {
    if !base.is_finite() || !exp.is_finite() {
        return None;
    }
    if exp.fract() == 0.0 && (-1024.0..=1024.0).contains(&exp) {
        let out = pow_int(base, exp as i32);
        return out.is_finite().then_some(out);
    }
    if base == 0.0 {
        return (exp > 0.0).then_some(0.0);
    }
    if base < 0.0 {
        return None;
    }
    let ln_base = det_ln(base)?;
    det_exp(exp * ln_base)
}

fn apply_unit(qty: Qty, unit: UnitSpec) -> Option<Qty> {
    let out = match (qty, unit) {
        (Qty::Bare(v) | Qty::Ratio(v), UnitSpec::Linear { scale_to_si, dim }) => Qty::Linear { si: v * scale_to_si, dim },
        (Qty::Bare(v) | Qty::Ratio(v), UnitSpec::Temp(scale)) => Qty::Temp { value: v, scale },
        (Qty::Bare(v) | Qty::Ratio(v), UnitSpec::Percent) => Qty::Ratio(v * 0.01),
        _ => return None,
    };
    out.is_finite().then_some(out)
}

fn convert_to_target(qty: Qty, target: FeaUnit) -> Option<f64> {
    let out = match (qty, target) {
        // Bare numbers take the field's native unit directly.
        (Qty::Bare(v), _) => v,
        // Percentages and dimensionless ratios.
        (Qty::Ratio(r), FeaUnit::Percent) => r * 100.0,
        (Qty::Ratio(r), FeaUnit::Scalar) => r,
        // Absolute temperature (`°C`).
        (Qty::Temp { value, scale }, FeaUnit::TempC) => scale.to_abs_c(value),
        // Temperature difference (`Δ°C` / `K`).
        (Qty::Temp { value, scale }, FeaUnit::TempDeltaC) => scale.to_delta_k(value),
        (Qty::Linear { si, dim }, FeaUnit::TempDeltaC) if dim == Dim::TEMP => si,
        // Linear physical dimensions.
        (Qty::Linear { si, dim }, FeaUnit::Mm) if dim == Dim::LENGTH => si * 1e3,
        (Qty::Linear { si, dim }, FeaUnit::ForceN) if dim == Dim::FORCE => si,
        (Qty::Linear { si, dim }, FeaUnit::MomentNm) if dim == Dim::MOMENT => si,
        (Qty::Linear { si, dim }, FeaUnit::PressureMPa) if dim == Dim::PRESSURE => si * 1e-6,
        (Qty::Linear { si, dim }, FeaUnit::PressurePa) if dim == Dim::PRESSURE => si,
        (Qty::Linear { si, dim }, FeaUnit::ModulusGPa) if dim == Dim::PRESSURE => si * 1e-9,
        (Qty::Linear { si, dim }, FeaUnit::FreqHz) if dim == Dim::FREQ => si,
        (Qty::Linear { si, dim }, FeaUnit::Rpm) if dim == Dim::FREQ => si * 60.0,
        (Qty::Linear { si, dim }, FeaUnit::VelocityMs) if dim == Dim::VELOCITY => si,
        (Qty::Linear { si, dim }, FeaUnit::TimeS) if dim == Dim::TIME => si,
        (Qty::Linear { si, dim }, FeaUnit::HeatFluxKwM2) if dim == Dim::HEAT_FLUX => si * 1e-3,
        (Qty::Linear { si, dim }, FeaUnit::HeatGenKwM3) if dim == Dim::HEAT_GEN => si * 1e-3,
        (Qty::Linear { si, dim }, FeaUnit::ConvectionWm2K) if dim == Dim::CONVECTION => si,
        (Qty::Linear { si, dim }, FeaUnit::PowerW) if dim == Dim::POWER => si,
        (Qty::Linear { si, dim }, FeaUnit::ConductivityWmK) if dim == Dim::CONDUCTIVITY => si,
        (Qty::Linear { si, dim }, FeaUnit::SpecificHeat) if dim == Dim::SPECIFIC_HEAT => si,
        (Qty::Linear { si, dim }, FeaUnit::DensityKgM3) if dim == Dim::DENSITY => si,
        (Qty::Linear { si, dim }, FeaUnit::LengthM) if dim == Dim::LENGTH => si,
        (Qty::Linear { si, dim }, FeaUnit::TimeMs) if dim == Dim::TIME => si * 1e3,
        (Qty::Linear { si, dim }, FeaUnit::AccelerationMs2) if dim == Dim::ACCELERATION => si,
        (Qty::Linear { si, dim }, FeaUnit::ViscosityPaS) if dim == Dim::VISCOSITY => si,
        _ => return None,
    };
    out.is_finite().then_some(out)
}

fn is_unit_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | 'µ' | 'μ' | '²' | '³')
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0, depth: 0 }
    }

    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        let ws_bytes: usize = rest.chars().take_while(|c| c.is_whitespace()).map(char::len_utf8).sum();
        self.pos = self.pos.saturating_add(ws_bytes);
    }

    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let c = self.peek_char()?;
        self.pos = self.pos.saturating_add(c.len_utf8());
        Some(c)
    }

    fn at_end(&mut self) -> bool {
        self.skip_ws();
        self.rest().is_empty()
    }

    /// Runs `parse` one nesting level deeper. Every recursive entry point goes through here so that
    /// hostile parentheses or power chains fail cleanly instead of overflowing the stack.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Option<Qty>) -> Option<Qty> {
        if self.depth >= MAX_RECURSION_DEPTH {
            return None;
        }
        self.depth += 1;
        let out = parse(self);
        self.depth -= 1;
        out
    }

    fn parse_expr(&mut self) -> Option<Qty> {
        self.nested(Self::parse_add)
    }

    fn parse_add(&mut self) -> Option<Qty> {
        let mut acc = self.parse_term()?;
        loop {
            self.skip_ws();
            let op = match self.peek_char() {
                Some('+') => '+',
                Some('-' | '−') => '-',
                _ => break,
            };
            self.advance_char();
            let rhs = self.parse_term()?;
            acc = if op == '+' { acc.add(rhs)? } else { acc.sub(rhs)? };
        }
        Some(acc)
    }

    fn parse_term(&mut self) -> Option<Qty> {
        let mut acc = self.parse_signed_pow()?;
        if let Some(u) = self.try_parse_unit() {
            acc = apply_unit(acc, u)?;
        }
        loop {
            self.skip_ws();
            let op = match self.peek_char() {
                Some('*' | '×' | '·') => '*',
                Some('/' | '÷') => '/',
                _ => break,
            };
            self.advance_char();
            let rhs_base = self.parse_signed_pow()?;
            let rhs_unit = self.try_parse_unit();
            match (op, acc, rhs_base, rhs_unit) {
                // Dimensionless LHS with a trailing unit on a dimensionless RHS:
                // e.g. `1/4 in` -> `(1/4) in`, `2 * 50 lbf` -> `(2 * 50) lbf`.
                ('*', Qty::Bare(a), Qty::Bare(b), Some(u)) => {
                    acc = apply_unit(Qty::Bare(a * b), u)?;
                }
                ('/', Qty::Bare(a), Qty::Bare(b), Some(u)) => {
                    if b == 0.0 {
                        return None;
                    }
                    acc = apply_unit(Qty::Bare(a / b), u)?;
                }
                (op, lhs, rhs, opt_u) => {
                    let rhs = match opt_u {
                        Some(u) => apply_unit(rhs, u)?,
                        None => rhs,
                    };
                    acc = if op == '*' { lhs.mul(rhs)? } else { lhs.div(rhs)? };
                }
            }
        }
        Some(acc)
    }

    /// Parses optional leading unary `+`/`-` followed by a power expression (without trailing unit,
    /// so `-40 F` evaluates `(-40)` before attaching `F` -> `-40 °C`, while `-2^2` is `-(2^2) = -4`).
    fn parse_signed_pow(&mut self) -> Option<Qty> {
        let mut neg = false;
        loop {
            self.skip_ws();
            match self.peek_char() {
                Some('+') => {
                    self.advance_char();
                }
                Some('-' | '−') => {
                    self.advance_char();
                    neg = !neg;
                }
                _ => break,
            }
        }
        let val = self.parse_pow()?;
        Some(if neg { val.neg() } else { val })
    }

    fn parse_pow(&mut self) -> Option<Qty> {
        let base = self.parse_primary()?;
        self.skip_ws();
        if self.peek_char() == Some('^') {
            self.advance_char();
            let exp = self.nested(Self::parse_signed_pow)?;
            base.pow(exp)
        } else {
            Some(base)
        }
    }

    fn parse_primary(&mut self) -> Option<Qty> {
        self.skip_ws();
        match self.peek_char()? {
            '(' => {
                self.advance_char();
                let inner = self.parse_expr()?;
                self.skip_ws();
                if self.advance_char() != Some(')') {
                    return None;
                }
                Some(inner)
            }
            '0'..='9' | '.' => self.parse_number().map(Qty::Bare),
            'π' => {
                self.advance_char();
                if self.peek_char().is_some_and(is_unit_word_char) {
                    return None;
                }
                Some(Qty::Bare(PI))
            }
            'p' | 'P' => self.try_parse_pi().map(Qty::Bare),
            _ => None,
        }
    }

    fn try_parse_pi(&mut self) -> Option<f64> {
        let rest = self.rest();
        let after = rest.strip_prefix("pi").or_else(|| rest.strip_prefix("PI")).or_else(|| rest.strip_prefix("Pi"))?;
        if after.chars().next().is_some_and(is_unit_word_char) {
            return None;
        }
        self.pos = self.pos.saturating_add(2);
        Some(PI)
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        let bytes = self.src.as_bytes();
        let mut i = start;
        let mut has_digit = false;

        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            has_digit = true;
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                has_digit = true;
                i += 1;
            }
        }
        if !has_digit {
            return None;
        }
        // Optional scientific notation exponent: `1e6`, `2.5e-3`, `1E+4`.
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(bytes.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if bytes.get(j).is_some_and(u8::is_ascii_digit) {
                i = j + 1;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
        }
        let slice = self.src.get(start..i)?;
        let val: f64 = slice.parse().ok()?;
        if !val.is_finite() {
            return None;
        }
        self.pos = i;
        Some(val)
    }

    /// Match the longest valid unit suffix at the current position (after optional whitespace).
    fn try_parse_unit(&mut self) -> Option<UnitSpec> {
        let saved = self.pos;
        self.skip_ws();
        let rest = self.rest();
        if rest.is_empty() {
            self.pos = saved;
            return None;
        }
        let mut best: Option<(usize, UnitSpec)> = None;
        for &(sym, spec) in UNITS {
            if let Some(after) = rest.strip_prefix(sym) {
                if after.chars().next().is_some_and(is_unit_word_char) {
                    continue;
                }
                if best.is_none_or(|(best_len, _)| sym.len() > best_len) {
                    best = Some((sym.len(), spec));
                }
            }
        }
        if let Some((len, spec)) = best {
            self.pos = self.pos.saturating_add(len);
            Some(spec)
        } else {
            self.pos = saved;
            None
        }
    }
}

/// Hover text for a numeric field that accepts units.
pub const INPUT_HINT: &str = "Type a value with units, e.g. 2 in or 50 lbf";

impl FeaUnit {
    /// The unit a panel field shows, from the label it displays (`"mm"`, `" W/(m·K)"`, `"N·m"`).
    /// An empty or `-` label is a dimensionless number. `None` for a label with no matching unit,
    /// so the field keeps egui's plain number parser.
    #[must_use]
    pub fn from_display(label: &str) -> Option<Self> {
        Some(match label.trim() {
            "" | "-" => Self::Scalar,
            "mm" => Self::Mm,
            "m" => Self::LengthM,
            "N" => Self::ForceN,
            "N·m" => Self::MomentNm,
            "Pa" => Self::PressurePa,
            "MPa" => Self::PressureMPa,
            "GPa" => Self::ModulusGPa,
            "°C" => Self::TempC,
            "Hz" => Self::FreqHz,
            "rpm" => Self::Rpm,
            "m/s" => Self::VelocityMs,
            "m/s²" => Self::AccelerationMs2,
            "s" => Self::TimeS,
            "ms" => Self::TimeMs,
            "W" => Self::PowerW,
            "kW/m²" => Self::HeatFluxKwM2,
            "kW/m³" => Self::HeatGenKwM3,
            "W/(m²·K)" => Self::ConvectionWm2K,
            "W/(m·K)" => Self::ConductivityWmK,
            "J/(kg·K)" => Self::SpecificHeat,
            "kg/m³" => Self::DensityKgM3,
            "Pa·s" => Self::ViscosityPaS,
            "%" => Self::Percent,
            _ => return None,
        })
    }
}

/// The `DragValue::custom_parser` for a field shown in `unit`: typed text goes through [`parse_expr`]
/// and the value comes back in the field's own display unit.
pub fn parser(unit: FeaUnit, doc: Option<&solidcraft_engine::doc::Document>) -> impl Fn(&str) -> Option<f64> + '_ {
    move |text| parse_expr(text, unit, doc)
}

/// Evaluate `input` into a finite `f64` expressed in `target`.
///
/// Accepts bare numbers, arithmetic expressions (`+`, `-`, `*`, `/`, `^`, unary `+`/`-`,
/// parentheses, scientific notation, `pi`), and unit-annotated values/expressions such as
/// `2 * 50 lbf`, `(100 + 20) psi`, `1/4 in`, or `212 F`.
///
/// When `target` is [`FeaUnit::Mm`] or [`FeaUnit::Scalar`] and `input` references SolidCraft
/// user parameters (e.g. `wall_thickness / 2`), falls back cleanly to `doc.eval(...)`.
/// Returns `None` on empty/malformed input, incompatible physical dimensions, or non-finite values.
#[must_use]
pub fn parse_expr(input: &str, target: FeaUnit, doc: Option<&solidcraft_engine::doc::Document>) -> Option<f64> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_INPUT_BYTES {
        return None;
    }

    let mut parser = Parser::new(trimmed);
    if let Some(qty) = parser.parse_expr()
        && parser.at_end()
    {
        return convert_to_target(qty, target);
    }

    if let Some(doc) = doc {
        let kind = match target {
            FeaUnit::Mm => Some(solidcraft_engine::doc::expr::Kind::Length),
            FeaUnit::Scalar => Some(solidcraft_engine::doc::expr::Kind::Unitless),
            _ => None,
        };
        if let Some(kind) = kind {
            return doc.eval(trimmed, kind).ok().filter(|v| v.is_finite());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: Option<f64>, expected: f64, rel_tol: f64) {
        let v = actual.unwrap_or_else(|| panic!("expected Some({expected}), got None"));
        let diff = (v - expected).abs();
        let scale = expected.abs().max(1.0);
        assert!(diff <= rel_tol * scale, "got {v}, expected {expected} (diff {diff} > tol {})", rel_tol * scale);
    }

    #[test]
    fn arithmetic_and_precedence() {
        approx(parse_expr("42", FeaUnit::Scalar, None), 42.0, 1e-12);
        approx(parse_expr(" -3.5 ", FeaUnit::Scalar, None), -3.5, 1e-12);
        approx(parse_expr("+2.5", FeaUnit::Scalar, None), 2.5, 1e-12);
        approx(parse_expr(".5 + .25", FeaUnit::Scalar, None), 0.75, 1e-12);
        approx(parse_expr("1 + 2 * 3", FeaUnit::Scalar, None), 7.0, 1e-12);
        approx(parse_expr("(1 + 2) * 3", FeaUnit::Scalar, None), 9.0, 1e-12);
        approx(parse_expr("2^3 + 1", FeaUnit::Scalar, None), 9.0, 1e-12);
        approx(parse_expr("-2^2", FeaUnit::Scalar, None), -4.0, 1e-12);
        approx(parse_expr("(-2)^2", FeaUnit::Scalar, None), 4.0, 1e-12);
        approx(parse_expr("2^-3", FeaUnit::Scalar, None), 0.125, 1e-12);
        approx(parse_expr("9^0.5", FeaUnit::Scalar, None), 3.0, 1e-12);
        approx(parse_expr("8^(1/3)", FeaUnit::Scalar, None), 2.0, 1e-12);
        approx(parse_expr("1e6 / 2.5e3", FeaUnit::Scalar, None), 400.0, 1e-12);
        approx(parse_expr("2.5e-3", FeaUnit::Scalar, None), 0.0025, 1e-12);
        approx(parse_expr("2 * pi", FeaUnit::Scalar, None), TAU, 1e-12);
    }

    #[test]
    fn length_force_moment_and_pressure_conversions() {
        approx(parse_expr("1/4 in", FeaUnit::Mm, None), 6.35, 1e-12);
        approx(parse_expr("1 inch", FeaUnit::Mm, None), 25.4, 1e-12);
        approx(parse_expr("1 ft", FeaUnit::Mm, None), 304.8, 1e-12);
        approx(parse_expr("100 mil", FeaUnit::Mm, None), 2.54, 1e-12);
        approx(parse_expr("500 um", FeaUnit::Mm, None), 0.5, 1e-12);
        approx(parse_expr("500 µm", FeaUnit::Mm, None), 0.5, 1e-12);
        approx(parse_expr("2.5 cm + 5 mm", FeaUnit::Mm, None), 30.0, 1e-12);
        approx(parse_expr("0.01 m", FeaUnit::Mm, None), 10.0, 1e-12);

        approx(parse_expr("2 * 50 lbf", FeaUnit::ForceN, None), 100.0 * LBF_N, 1e-12);
        approx(parse_expr("1.5 kN", FeaUnit::ForceN, None), 1500.0, 1e-12);
        approx(parse_expr("0.5 MN", FeaUnit::ForceN, None), 500_000.0, 1e-12);
        approx(parse_expr("10 kgf", FeaUnit::ForceN, None), 98.0665, 1e-12);
        approx(parse_expr("16 ozf", FeaUnit::ForceN, None), LBF_N, 1e-12);

        approx(parse_expr("10 N*m", FeaUnit::MomentNm, None), 10.0, 1e-12);
        approx(parse_expr("10 Nm", FeaUnit::MomentNm, None), 10.0, 1e-12);
        approx(parse_expr("10 N·m", FeaUnit::MomentNm, None), 10.0, 1e-12);
        approx(parse_expr("50 lbf*ft", FeaUnit::MomentNm, None), 50.0 * LBF_FT_NM, 1e-12);
        approx(parse_expr("50 lbf-ft", FeaUnit::MomentNm, None), 50.0 * LBF_FT_NM, 1e-12);
        approx(parse_expr("50 ft-lbf", FeaUnit::MomentNm, None), 50.0 * LBF_FT_NM, 1e-12);
        approx(parse_expr("12 lbf*in", FeaUnit::MomentNm, None), 12.0 * LBF_IN_NM, 1e-12);
        approx(parse_expr("12 in-lbf", FeaUnit::MomentNm, None), 12.0 * LBF_IN_NM, 1e-12);
        approx(parse_expr("50 N * 2 m", FeaUnit::MomentNm, None), 100.0, 1e-12);

        approx(parse_expr("(100 + 20) psi", FeaUnit::PressureMPa, None), 120.0 * PSI_PA * 1e-6, 1e-12);
        approx(parse_expr("10 ksi", FeaUnit::PressureMPa, None), 10_000.0 * PSI_PA * 1e-6, 1e-12);
        approx(parse_expr("1 bar", FeaUnit::PressurePa, None), 1e5, 1e-12);
        approx(parse_expr("1 atm", FeaUnit::PressurePa, None), 101_325.0, 1e-12);
        approx(parse_expr("500 kPa", FeaUnit::PressureMPa, None), 0.5, 1e-12);
        approx(parse_expr("200000 MPa", FeaUnit::ModulusGPa, None), 200.0, 1e-12);
        approx(parse_expr("29000 ksi", FeaUnit::ModulusGPa, None), 29e6 * PSI_PA * 1e-9, 1e-12);
        approx(parse_expr("100 N / (10 mm)^2", FeaUnit::PressureMPa, None), 1.0, 1e-12);
    }

    #[test]
    fn temperature_frequency_velocity_time_thermal_and_density() {
        approx(parse_expr("212 F", FeaUnit::TempC, None), 100.0, 1e-12);
        approx(parse_expr("32 °F", FeaUnit::TempC, None), 0.0, 1e-12);
        approx(parse_expr("-40 degF", FeaUnit::TempC, None), -40.0, 1e-12);
        approx(parse_expr("300 K", FeaUnit::TempC, None), 26.85, 1e-12);
        approx(parse_expr("25 °C", FeaUnit::TempC, None), 25.0, 1e-12);
        approx(parse_expr("-10 degC", FeaUnit::TempC, None), -10.0, 1e-12);
        approx(parse_expr("18 F", FeaUnit::TempDeltaC, None), 10.0, 1e-12);
        approx(parse_expr("15 K", FeaUnit::TempDeltaC, None), 15.0, 1e-12);
        // Differences of absolute temperatures are spans, not absolute temperatures.
        approx(parse_expr("100 F - 50 F", FeaUnit::TempDeltaC, None), 50.0 * 5.0 / 9.0, 1e-12);
        approx(parse_expr("25 C - 10 C", FeaUnit::TempDeltaC, None), 15.0, 1e-12);
        approx(parse_expr("100 F - 0 C", FeaUnit::TempDeltaC, None), (100.0 - 32.0) * 5.0 / 9.0, 1e-9);
        assert_eq!(parse_expr("100 F - 50 F", FeaUnit::TempC, None), None);
        assert_eq!(parse_expr("20 C + 20 C", FeaUnit::TempC, None), None);

        approx(parse_expr("1.5 kHz", FeaUnit::FreqHz, None), 1500.0, 1e-12);
        approx(parse_expr("600 rpm", FeaUnit::FreqHz, None), 10.0, 1e-12);
        approx(parse_expr("2 * pi rad/s", FeaUnit::FreqHz, None), 1.0, 1e-12);
        approx(parse_expr("50 Hz", FeaUnit::Rpm, None), 3000.0, 1e-12);
        approx(parse_expr("2 * pi rad/s", FeaUnit::Rpm, None), 60.0, 1e-12);

        approx(parse_expr("36 km/h", FeaUnit::VelocityMs, None), 10.0, 1e-12);
        approx(parse_expr("500 mm/s", FeaUnit::VelocityMs, None), 0.5, 1e-12);
        approx(parse_expr("60 mph", FeaUnit::VelocityMs, None), 26.8224, 1e-9);
        approx(parse_expr("10 ft/s", FeaUnit::VelocityMs, None), 3.048, 1e-12);
        approx(parse_expr("10 m / 2 s", FeaUnit::VelocityMs, None), 5.0, 1e-12);

        approx(parse_expr("250 ms", FeaUnit::TimeS, None), 0.25, 1e-12);
        approx(parse_expr("500 µs", FeaUnit::TimeS, None), 5e-4, 1e-12);
        approx(parse_expr("500 us", FeaUnit::TimeS, None), 5e-4, 1e-12);
        approx(parse_expr("2 min", FeaUnit::TimeS, None), 120.0, 1e-12);
        approx(parse_expr("0.5 hr", FeaUnit::TimeS, None), 1800.0, 1e-12);

        approx(parse_expr("2.5 kW", FeaUnit::PowerW, None), 2500.0, 1e-12);
        approx(parse_expr("500 mW", FeaUnit::PowerW, None), 0.5, 1e-12);
        approx(parse_expr("5000 W/m2", FeaUnit::HeatFluxKwM2, None), 5.0, 1e-12);
        approx(parse_expr("12 kW/m²", FeaUnit::HeatFluxKwM2, None), 12.0, 1e-12);
        approx(parse_expr("50000 W/m3", FeaUnit::HeatGenKwM3, None), 50.0, 1e-12);
        approx(parse_expr("25 W/(m²·K)", FeaUnit::ConvectionWm2K, None), 25.0, 1e-12);
        approx(parse_expr("205 W/mK", FeaUnit::ConductivityWmK, None), 205.0, 1e-12);
        approx(parse_expr("205 W/(m*K)", FeaUnit::ConductivityWmK, None), 205.0, 1e-12);
        approx(parse_expr("205 W/(m·K)", FeaUnit::ConductivityWmK, None), 205.0, 1e-12);
        approx(parse_expr("896 J/kgK", FeaUnit::SpecificHeat, None), 896.0, 1e-12);
        approx(parse_expr("896 J/(kg*K)", FeaUnit::SpecificHeat, None), 896.0, 1e-12);
        approx(parse_expr("896 J/(kg·K)", FeaUnit::SpecificHeat, None), 896.0, 1e-12);
        approx(parse_expr("7850 kg/m3", FeaUnit::DensityKgM3, None), 7850.0, 1e-12);
        approx(parse_expr("7850 kg/m³", FeaUnit::DensityKgM3, None), 7850.0, 1e-12);
        approx(parse_expr("7.85 g/cm3", FeaUnit::DensityKgM3, None), 7850.0, 1e-12);
        approx(parse_expr("7.85 g/cm³", FeaUnit::DensityKgM3, None), 7850.0, 1e-12);

        approx(parse_expr("50%", FeaUnit::Percent, None), 50.0, 1e-12);
        approx(parse_expr("50", FeaUnit::Percent, None), 50.0, 1e-12);
        approx(parse_expr("2%", FeaUnit::Scalar, None), 0.02, 1e-12);
        approx(parse_expr("100 N * 50%", FeaUnit::ForceN, None), 50.0, 1e-12);
    }

    #[test]
    fn rejects_incompatible_dimensions_non_finite_and_hostile_input() {
        assert_eq!(parse_expr("50 lbf", FeaUnit::TempC, None), None);
        assert_eq!(parse_expr("10 mm", FeaUnit::ForceN, None), None);
        assert_eq!(parse_expr("100 psi", FeaUnit::VelocityMs, None), None);
        assert_eq!(parse_expr("25 °C", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("50%", FeaUnit::ForceN, None), None);
        assert_eq!(parse_expr("10 mm + 5 N", FeaUnit::Mm, None), None);
        assert_eq!(parse_expr("100 mN", FeaUnit::ForceN, None), Some(0.1));
        assert_eq!(parse_expr("1 / 0", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("1e308 * 1e308", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("(-2)^0.5", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("   ", FeaUnit::Mm, None), None);
        assert_eq!(parse_expr("10 foo", FeaUnit::Mm, None), None);
        // Deeply nested parentheses must never overflow the stack.
        let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert_eq!(parse_expr(&deep, FeaUnit::Scalar, None), None);
        let deeper = format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000));
        assert_eq!(parse_expr(&deeper, FeaUnit::Scalar, None), None);
        // Right-associative power chains recurse too; they must stop cleanly as well.
        let tower = format!("{}2", "2^".repeat(500));
        assert_eq!(parse_expr(&tower, FeaUnit::Scalar, None), None);
        let neg_tower = format!("{}2", "2^-".repeat(300));
        assert_eq!(parse_expr(&neg_tower, FeaUnit::Scalar, None), None);
        // Non-finite spellings and overflowing literals are rejected, not propagated.
        assert_eq!(parse_expr("NaN", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("inf", FeaUnit::Mm, None), None);
        assert_eq!(parse_expr("1e400", FeaUnit::Scalar, None), None);
        assert_eq!(parse_expr("1e400 mm", FeaUnit::Mm, None), None);
        assert_eq!(parse_expr("1e308 * 10", FeaUnit::Scalar, None), None);
        // A wrong-dimension value typed into a length field never becomes a length.
        assert_eq!(parse_expr("5 N", FeaUnit::Mm, None), None);
    }

    #[test]
    fn falls_back_to_document_user_parameters_for_mm_and_scalar() {
        let mut doc = solidcraft_engine::doc::Document::new("Test");
        doc.set_param("wall_thickness", "12 mm", Some("mm"), None).unwrap();
        doc.set_param("scale_k", "2.5", Some(""), None).unwrap();

        approx(parse_expr("wall_thickness / 2", FeaUnit::Mm, Some(&doc)), 6.0, 1e-12);
        approx(parse_expr("wall_thickness + 3 mm", FeaUnit::Mm, Some(&doc)), 15.0, 1e-12);
        approx(parse_expr("scale_k * 2", FeaUnit::Scalar, Some(&doc)), 5.0, 1e-12);
        // Unit-dimension mismatch still fails cleanly even with a document present.
        assert_eq!(parse_expr("50 lbf", FeaUnit::Mm, Some(&doc)), None);
        assert_eq!(parse_expr("5 N", FeaUnit::Mm, Some(&doc)), None);
        // Unknown parameter fails cleanly.
        assert_eq!(parse_expr("no_such_param / 2", FeaUnit::Mm, Some(&doc)), None);
    }

    #[test]
    fn display_units_the_panel_shows_convert_to_their_own_scale() {
        approx(parse_expr("1.5 m", FeaUnit::LengthM, None), 1.5, 1e-12);
        approx(parse_expr("2 in", FeaUnit::LengthM, None), 0.0508, 1e-12);
        approx(parse_expr("1 m", FeaUnit::Mm, None), 1000.0, 1e-12);
        approx(parse_expr("250 ms", FeaUnit::TimeMs, None), 250.0, 1e-12);
        approx(parse_expr("0.5 s", FeaUnit::TimeMs, None), 500.0, 1e-12);
        approx(parse_expr("9.81 m/s²", FeaUnit::AccelerationMs2, None), 9.81, 1e-12);
        approx(parse_expr("9.81 m/s2", FeaUnit::AccelerationMs2, None), 9.81, 1e-12);
        approx(parse_expr("1 cP", FeaUnit::ViscosityPaS, None), 1e-3, 1e-12);
        approx(parse_expr("1.8 mPa·s", FeaUnit::ViscosityPaS, None), 1.8e-3, 1e-12);
        // Speed, acceleration and length never swap places.
        assert_eq!(parse_expr("10 m/s", FeaUnit::AccelerationMs2, None), None);
        assert_eq!(parse_expr("10 m/s²", FeaUnit::VelocityMs, None), None);
        assert_eq!(parse_expr("10 m", FeaUnit::TimeMs, None), None);
    }

    #[test]
    fn field_labels_map_to_the_unit_they_display() {
        assert_eq!(FeaUnit::from_display(" mm"), Some(FeaUnit::Mm));
        assert_eq!(FeaUnit::from_display(" °C"), Some(FeaUnit::TempC));
        assert_eq!(FeaUnit::from_display(" W/(m·K)"), Some(FeaUnit::ConductivityWmK));
        assert_eq!(FeaUnit::from_display("N·m"), Some(FeaUnit::MomentNm));
        assert_eq!(FeaUnit::from_display("-"), Some(FeaUnit::Scalar));
        assert_eq!(FeaUnit::from_display(""), Some(FeaUnit::Scalar));
        // A label with no matching unit (a user parameter unit, a µ/K coefficient) gets no parser.
        assert_eq!(FeaUnit::from_display(" µ/K"), None);
        assert_eq!(FeaUnit::from_display(" kg"), None);
        assert_eq!(FeaUnit::from_display("log10(N)"), None);
    }

    #[test]
    fn parser_closure_reads_the_same_text_as_parse_expr() {
        let p = parser(FeaUnit::Mm, None);
        approx(p("2 in"), 50.8, 1e-12);
        assert_eq!(p("5 N"), None);
        assert_eq!(p(""), None);
        assert_eq!(p("NaN"), None);
    }

    #[test]
    fn temperature_differences_are_spans_and_absolute_temperatures_do_not_add() {
        approx(parse_expr("100 F - 50 F", FeaUnit::TempDeltaC, None), 50.0 * 5.0 / 9.0, 1e-12);
        assert_eq!(parse_expr("100 F - 50 F", FeaUnit::TempC, None), None);
        approx(parse_expr("100 C - 20 C", FeaUnit::TempDeltaC, None), 80.0, 1e-12);
        // Mixed scales are ambiguous (a 5 K step, or 5 kelvin absolute?), so they are refused.
        assert_eq!(parse_expr("100 C - 5 K", FeaUnit::TempDeltaC, None), None);
        assert_eq!(parse_expr("5 K - 100 C", FeaUnit::TempDeltaC, None), None);
        assert_eq!(parse_expr("20 C + 20 C", FeaUnit::TempDeltaC, None), None);
        assert_eq!(parse_expr("20 C + 5", FeaUnit::TempC, None), None);
    }
}
