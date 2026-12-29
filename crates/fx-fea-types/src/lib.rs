//! Kernel-free FEA wire protocol and study definition types.
//!
//! # Canonical Units
//! All coordinates and geometry entering [`WireGeometry`] are in **metres (SI)**,
//! stresses/moduli in **pascals (Pa)**, forces in **newtons (N)**, density in
//! **kg/m³**, and acceleration in **m/s²**. SolidCraft's millimetre coordinates
//! (`mm`, `mm²`, `mm³`) are converted exactly once at the SolidCraft -> wire boundary
//! using [`mm_to_m`], [`mm2_to_m2`], and [`mm3_to_m3`].
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Wire protocol version matching `fx-sim-wire` in `fea-worker`; bump both together on every
/// wire change. v3 covers everything added after v2 (assemblies through CFD); from v3 the
/// worker refuses a job field it does not know, so an older worker cannot silently drop a newer
/// setting. v4 adds capability advertisement on [`WireWorkerInfo`], explicit drop-test velocity
/// mode and observed floor-contact speed, design-life and per-body fatigue reporting, net
/// per-boundary thermal heat flows with negligible-flow balance indicators, and gross-scale /
/// moment equilibrium diagnostics. These types stay lenient on read: the study types are saved
/// in designs.
pub const PROTOCOL_VERSION: u32 = 4;

/// Capability: CFD internal flow supports body-qualified inlet/outlet face references.
pub const CAP_CFD_BODY_PORTS: &str = "cfd_body_ports";
/// Capability: drop test honours explicit [`WireDropVelocityMode`] and reports observed floor contact.
pub const CAP_DROP_VELOCITY_MODE: &str = "drop_velocity_mode";
/// Capability: fatigue keeps the loads named in [`WireFatigueConfig::constant`] at their set value
/// while the others go through the load cycle.
pub const CAP_FATIGUE_CONSTANT_LOADS: &str = "fatigue_constant_loads";
/// Capability: fatigue `min_fatigue_sf` is evaluated at `design_cycles` with proportional load scaling.
pub const CAP_FATIGUE_DESIGN_LIFE_SF: &str = "fatigue_design_life_sf";
/// Capability: fatigue evaluates per-body material limits and populates `body_results`.
pub const CAP_FATIGUE_PER_BODY: &str = "fatigue_per_body";
/// Capability: fatigue takes amplitude and mean from the stress tensor, so compression is not read
/// as tension, and reports the most damaged point ([`WireFatigueSummary::governing`]).
pub const CAP_FATIGUE_SIGNED_STRESS: &str = "fatigue_signed_stress";
/// Capability: fatigue accepts a measured S–N curve ([`WireFatigueConfig::sn_curve`]) and the
/// Smith–Watson–Topper correction.
pub const CAP_FATIGUE_MEASURED_CURVE: &str = "fatigue_measured_curve";
/// Capability: fatigue estimates the life with Neuber's allowance for small notches
/// ([`WireFatigueConfig::notch_material`]) beside the reported one.
pub const CAP_FATIGUE_NOTCH_SUPPORT: &str = "fatigue_notch_support";
/// Capability: fatigue reads lives from a design curve below the median one
/// ([`WireFatigueConfig::scatter`]).
pub const CAP_FATIGUE_SCATTER: &str = "fatigue_scatter";
/// Capability: fatigue gives a material without a proven endurance limit a life longer than the
/// cycles its strength is known at ([`WireFatigueSummary::life_beyond_cycles`]), never an infinite one.
pub const CAP_FATIGUE_STRENGTH_CYCLES: &str = "fatigue_strength_cycles";
/// Capability: offset shell end loads preserve the physical line of action via balancing moments.
pub const CAP_SHELL_OFFSET_END_LOAD: &str = "shell_offset_end_load";
/// Capability: thermal summary reports net per-boundary heat transfers and negligible-flow balance.
pub const CAP_THERMAL_BOUNDARY_HEAT: &str = "thermal_boundary_heat";
/// Capability: volume VTU / FXVF exports align field names, units and component counts with surface exports.
pub const CAP_VOLUME_ALIGNED_FIELDS: &str = "volume_aligned_fields";

/// Capabilities advertised by the current protocol v4 worker/app pair.
pub const WORKER_CAPABILITIES: &[&str] = &[
    CAP_CFD_BODY_PORTS,
    CAP_DROP_VELOCITY_MODE,
    CAP_FATIGUE_CONSTANT_LOADS,
    CAP_FATIGUE_DESIGN_LIFE_SF,
    CAP_FATIGUE_MEASURED_CURVE,
    CAP_FATIGUE_NOTCH_SUPPORT,
    CAP_FATIGUE_PER_BODY,
    CAP_FATIGUE_SCATTER,
    CAP_FATIGUE_SIGNED_STRESS,
    CAP_FATIGUE_STRENGTH_CYCLES,
    CAP_SHELL_OFFSET_END_LOAD,
    CAP_THERMAL_BOUNDARY_HEAT,
    CAP_VOLUME_ALIGNED_FIELDS,
];

/// Worker binary & solver identity returned by `fea-worker version --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireWorkerInfo {
    pub protocol_version: u32,
    pub worker_version: String,
    pub worker_git_rev: String,
    pub fieldcraft_rev: String,
    /// Named solver/wire capabilities advertised by this worker build (protocol v4+; empty for
    /// older worker declarations).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl WireWorkerInfo {
    #[must_use]
    pub fn cache_fingerprint(&self) -> String {
        format!("p{}:{}:{}:{}", self.protocol_version, self.worker_version, self.worker_git_rev, self.fieldcraft_rev)
    }

    /// Whether this worker advertises the named capability.
    #[must_use]
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// Capabilities from `required` that this worker does not advertise.
    #[must_use]
    pub fn missing_capabilities<'a>(&self, required: &[&'a str]) -> Vec<&'a str> {
        required.iter().copied().filter(|cap| !self.has_capability(cap)).collect()
    }
}

/// Reverse-DNS key under `document.metadata` for persisted FEA study definitions.
pub const FEA_METADATA_KEY: &str = "com.jtn0123.fea";

/// Current schema version of the study data stored under [`FEA_METADATA_KEY`].
pub const STUDY_SCHEMA_VERSION: u32 = 1;

/// Maximum serialized size of `document.metadata["com.jtn0123.fea"]` (64 KiB cap).
pub const MAX_METADATA_BYTES: usize = 64 * 1024;

/// Maximum number of studies stored in a single document.
pub const MAX_STUDIES: usize = 64;

/// Maximum number of constraints or loads per study.
pub const MAX_BC_OR_LOADS: usize = 256;

/// Maximum number of face names referenced by a single constraint or load.
pub const MAX_FACES_PER_ITEM: usize = 1024;

pub const MM_TO_M: f64 = 1e-3;
pub const MM2_TO_M2: f64 = 1e-6;
pub const MM3_TO_M3: f64 = 1e-9;

#[inline]
#[must_use]
pub fn mm_to_m(v: [f64; 3]) -> [f64; 3] {
    [v[0] * MM_TO_M, v[1] * MM_TO_M, v[2] * MM_TO_M]
}

#[inline]
#[must_use]
pub fn mm2_to_m2(area_mm2: f64) -> f64 {
    area_mm2 * MM2_TO_M2
}

#[inline]
#[must_use]
pub fn mm3_to_m3(vol_mm3: f64) -> f64 {
    vol_mm3 * MM3_TO_M3
}

/// Top-level immutable analysis job written to `request.json` for `fea-worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireJob {
    pub protocol_version: u32,
    pub job_id: String,
    pub study_id: String,
    pub geometry: WireGeometry,
    pub material: WireMaterial,
    pub mesh: WireMeshSettings,
    pub constraints: Vec<WireConstraint>,
    pub loads: Vec<WireLoad>,
    #[serde(default)]
    pub limits: WireLimits,
    /// Ask the worker to also write the full volume mesh with nodal results as
    /// `results/mesh.vtu` (named by [`WireResultSummary::volume_vtu_file`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub export_volume_vtu: bool,
    /// Analysis kind (Phase 3A). Static jobs omit the key, so Phase 2 requests stay byte-identical.
    #[serde(default, skip_serializing_if = "WireAnalysisType::is_static")]
    pub analysis: WireAnalysisType,
    /// Phase 3C multi-body assembly: when not empty, these bodies replace `geometry` and
    /// `material` (each meshed separately; `mesh` is the default of a body without its own), and
    /// face references go through [`WireFaceRef`]. Single-body jobs leave it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<WireBody>,
    /// Bonded (mortar) ties between faces of different bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ties: Vec<WireTie>,
    /// Unilateral (frictional penalty) contact pairs between faces of different bodies
    /// (Phase 4A, nonlinear static only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<WireContact>,
    /// High-cycle fatigue (S–N) post-processing of the stress result (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatigue: Option<WireFatigueConfig>,
    /// Thin-wall shell idealization of the single body (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<WireShellSection>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Which analysis a study runs: linear static (the Phase 1–2 default), modal (natural
/// frequencies) or linear buckling (load factors of the applied preload).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAnalysisType {
    /// Linear static stress analysis.
    #[default]
    Static,
    /// Undamped natural frequencies and normalised mode shapes.
    Modal {
        /// Number of modes to extract.
        #[serde(default = "default_modal_modes")]
        modes: u32,
        /// Lowest frequency of interest in hertz.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_hz: Option<f64>,
        /// Highest frequency of interest in hertz.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_hz: Option<f64>,
    },
    /// Linear (eigenvalue) buckling: load factors that scale the static preload to instability.
    Buckle {
        /// Number of buckling modes to extract.
        #[serde(default = "default_buckle_modes")]
        modes: u32,
        /// Optional spectral shift: the eigen-solver looks for load factors near this value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shift: Option<f64>,
    },
    /// Steady-state heat conduction: temperatures and heat flux (Phase 3D).
    Thermal,
    /// Steady thermal solve followed by a linear static solve loaded by the thermal strain
    /// `alpha * (T - reference_temp_c)` (Phase 3D).
    ThermalStress {
        /// Stress-free reference temperature in degrees Celsius.
        #[serde(default = "default_reference_temp_c")]
        reference_temp_c: f64,
    },
    /// Incremental-iterative (Newton–Raphson) static solve with optional large deformation,
    /// elastic–plastic materials and unilateral contact (Phase 4A).
    NonlinearStatic {
        /// Large-deformation (total Lagrangian) kinematics.
        #[serde(default = "default_true")]
        nonlinear_geometry: bool,
        /// First load increment as a fraction of the full load (0..=1).
        #[serde(default = "default_initial_increment")]
        initial_increment: f64,
        /// Maximum number of load increments, cut-backs included.
        #[serde(default = "default_max_increments")]
        max_increments: u32,
        /// Backtracking line search on each Newton step.
        #[serde(default)]
        line_search: bool,
        /// Riks arc-length continuation instead of load control (Phase 5B): traces snap-through
        /// and limit points. Left out (load control) for Phase 4A studies.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arc_length: Option<WireArcLength>,
        /// Names of study loads applied as a bolt preload sequence (Phase 5B): ramped 0 → 100 %
        /// over the first half of the load history, then held while the service loads ramp.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        preload_loads: Vec<String>,
    },
    /// Transient heat conduction from a uniform initial temperature, stepped with the
    /// generalised-trapezoidal θ-method (Phase 4C).
    TransientThermal {
        /// End of the simulated time span in seconds.
        end_time_s: f64,
        /// Fixed time step in seconds.
        dt_s: f64,
        /// Uniform initial temperature in degrees Celsius.
        #[serde(default = "default_reference_temp_c")]
        initial_temp_c: f64,
        /// Time-integration parameter: `0.5` Crank–Nicolson, `1.0` backward Euler.
        #[serde(default = "default_theta")]
        theta: f64,
    },
    /// Steady-state harmonic (frequency response) of the applied loads (Phase 4C), solved
    /// directly at each frequency with structural damping: the loss factor is 2ζ, so a single mode
    /// peaks at 1/(2ζ) times its static deflection.
    Harmonic {
        /// First frequency of the sweep in hertz.
        start_hz: f64,
        /// Last frequency of the sweep in hertz.
        stop_hz: f64,
        /// Number of frequencies spread over the sweep. The worker adds one at each natural
        /// frequency inside it that the loads excite, so the results may hold more.
        #[serde(default = "default_harmonic_points")]
        points: u32,
        /// Damping ratio ζ, half the loss factor of the material.
        #[serde(default = "default_damping_ratio")]
        damping_ratio: f64,
        /// Space the sweep frequencies logarithmically instead of linearly.
        #[serde(default)]
        log_spacing: bool,
    },
    /// SIMP topology optimization (Phase 5D): maximizes stiffness at a target volume fraction.
    TopologyOpt {
        /// Target kept volume fraction in `(0.05, 0.95]` (default `0.40`).
        #[serde(default = "default_topo_volume_fraction")]
        volume_fraction: f64,
        /// SIMP penalization exponent `p` in `[1.0, 5.0]` (default `3.0`).
        #[serde(default = "default_topo_penalty")]
        penalty: f64,
        /// Sensitivity filter radius in metres (`<= 0.0` auto-picks `1.8 * avg_edge_len`; default `0.0`).
        #[serde(default)]
        filter_radius_m: f64,
        /// Maximum optimality-criteria iterations in `1..=100` (default `100`; studies usually settle
        /// at 70 to 90. It was `25`, which cut the layout off early).
        #[serde(default = "default_topo_max_iterations")]
        max_iterations: u32,
        /// Keep the elements touching a support or load face solid (default `true`, left out of
        /// the wire when `true` so Phase 5D studies serialize unchanged).
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        preserve_bc_regions: bool,
        /// Mirror-symmetry plane enforced on the layout: the plane through the part's centre
        /// normal to this axis (`None`: no symmetry).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        symmetry_plane: Option<WireSymmetryAxis>,
        /// Crisp solid/void edges: a density filter and a smoothed Heaviside projection with
        /// β-continuation drive the stiffness and volume (default `true`, also for studies saved
        /// before the field existed; `false` runs the earlier grey-edged SIMP). Left out of the
        /// wire when `true`.
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        crisp_edges: bool,
        /// Member thickness to aim for, in metres (`0.0`: none, the default). Not a guaranteed
        /// minimum: the filter radius becomes at least [`TOPOLOGY_THICKNESS_TO_RADIUS`] times this. Left out of the
        /// wire when `0.0`.
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        min_member_thickness_m: f64,
    },
    /// Explicit-dynamics drop test (Phase 5B): the part falls freely onto a rigid floor plane
    /// and the impact is integrated with central differences. Surface frame `k` is the state at
    /// [`WireDropSummary::history`]`[k]` (labelled `t = …`).
    DropTest {
        /// Free-fall height above the floor in metres (implies downward fall speed `sqrt(2 g h)`
        /// along `-floor_normal` when the resolved velocity mode is `AddToDropHeight`; ignored
        /// when it is `ReplaceDropHeight`; default `1.0`).
        #[serde(default = "default_drop_height_m")]
        drop_height_m: f64,
        /// Explicit initial velocity vector `[vx, vy, vz]` in m/s (added to the drop-height fall
        /// velocity when the resolved velocity mode is `AddToDropHeight`; replaces
        /// `drop_height_m` directly when it is `ReplaceDropHeight`).
        #[serde(default)]
        initial_velocity_m_s: [f64; 3],
        /// How `initial_velocity_m_s` combines with `drop_height_m`: `AddToDropHeight` adds it to
        /// the drop-height fall velocity; `ReplaceDropHeight` replaces `drop_height_m` with it.
        /// Absent (studies and jobs from before the field existed): the older rule of
        /// [`WireDropVelocityMode::resolve`], so a non-zero initial velocity replaces the drop
        /// height. Left out of the wire when absent; a study stored or edited through
        /// `sim.study.create`/`sim.study.update` always carries it
        /// ([`WireAnalysisType::resolve_drop_velocity_mode`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        velocity_mode: Option<WireDropVelocityMode>,
        /// Outward normal of the rigid floor plane (normalised by the worker).
        #[serde(default = "default_floor_normal")]
        floor_normal: [f64; 3],
        /// Clearance between the part's lowest point and the floor at the start, in metres.
        #[serde(default = "default_floor_offset_m")]
        floor_offset_m: f64,
        /// Coulomb friction coefficient between the part and the floor.
        #[serde(default = "default_floor_friction")]
        floor_friction: f64,
        /// Simulated time after the start of contact, in seconds.
        #[serde(default = "default_drop_duration_s")]
        duration_s: f64,
        /// Number of stored output frames.
        #[serde(default = "default_drop_frames")]
        frames: u32,
        /// Fraction of the critical (Courant) time step used.
        #[serde(default = "default_drop_dt_scale")]
        dt_scale: f64,
        /// Large-deformation (total Lagrangian) kinematics.
        #[serde(default = "default_true")]
        nonlinear_geometry: bool,
    },
    /// Random vibration (Phase 5B): a base acceleration PSD along `direction`, combined over the
    /// modes by the Miles / modal superposition method. Surface frame 0 is the 1σ (RMS)
    /// response and frame 1 the 3σ peak.
    RandomVibration {
        /// Base excitation direction (normalised by the worker).
        #[serde(default = "default_floor_normal")]
        direction: [f64; 3],
        /// Modal damping ratio ζ applied to every mode.
        #[serde(default = "default_psd_damping")]
        damping_ratio: f64,
        /// Breakpoints of the input acceleration PSD: `[frequency_hz, g²/Hz]`, ascending.
        #[serde(default)]
        psd_table: Vec<[f64; 2]>,
        /// Interpolate the PSD between breakpoints on log–log axes (else linearly).
        #[serde(default = "default_true")]
        log_log: bool,
        /// Most modes superposed.
        #[serde(default = "default_psd_max_modes")]
        max_modes: u32,
    },
    /// Steady or time-averaged incompressible flow around (wind tunnel) or through (internal duct)
    /// the part on a Cartesian grid, optionally coupled to conduction in the solid (conjugate
    /// heat transfer, Phase 5A). Needs no supports or loads: the flow domain and the solid heat
    /// power are the boundary conditions. Surface frame 0 carries [`FIELD_VELOCITY_MAG`],
    /// [`FIELD_PRESSURE`] and, with thermal coupling, [`FIELD_TEMPERATURE`].
    CfdFlow {
        /// External wind tunnel around the part, or internal flow through its passages.
        #[serde(default)]
        mode: WireFlowMode,
        /// Direction the fluid enters the domain along.
        #[serde(default)]
        flow_axis: WireFlowAxis,
        /// Uniform inlet speed in metres per second.
        #[serde(default = "default_cfd_inlet_velocity")]
        inlet_velocity_m_s: f64,
        /// Gauge pressure held at the outlet in pascals.
        #[serde(default)]
        outlet_pressure_pa: f64,
        /// Fluid density in kg/m³ (air at 20 °C by default).
        #[serde(default = "default_cfd_density")]
        fluid_density_kg_m3: f64,
        /// Fluid dynamic viscosity in Pa·s.
        #[serde(default = "default_cfd_viscosity")]
        fluid_viscosity_pa_s: f64,
        /// Fluid thermal conductivity in W/(m·K) (used with thermal coupling).
        #[serde(default = "default_cfd_conductivity")]
        fluid_conductivity_w_m_k: f64,
        /// Fluid specific heat in J/(kg·K) (used with thermal coupling).
        #[serde(default = "default_cfd_specific_heat")]
        fluid_specific_heat_j_kg_k: f64,
        /// Grid cell size in metres (`<= 0.0` lets the worker pick one; default `0.0`).
        /// Results and heat use this grid; a wind tunnel solves its air at the bodies on finer cells.
        #[serde(default)]
        cell_size_m: f64,
        /// Maximum number of steps for the flow to converge.
        #[serde(default = "default_cfd_max_steps")]
        max_steps: u32,
        /// Solve the energy equation in fluid and solid (conjugate heat transfer).
        #[serde(default)]
        thermal_coupling: bool,
        /// Inlet fluid temperature in degrees Celsius (used with thermal coupling).
        #[serde(default = "default_cfd_inlet_temp_c")]
        inlet_temp_c: f64,
        /// Heat generated uniformly in the solid in watts (used with thermal coupling).
        #[serde(default)]
        solid_heat_power_w: f64,
        /// Request the Smagorinsky model. The wind tunnel can enable it automatically. Internal flow ignores the request.
        #[serde(default)]
        turbulence: bool,
        /// Internal flow only: persistent names of the faces the fluid enters through (empty:
        /// infer from `flow_axis`, the whole upstream box face). Named faces must all look out of
        /// one side of the bodies' box; the flow enters only over their outline there, and other
        /// openings on that side are closed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inlet_faces: Vec<String>,
        /// Internal flow only: persistent names of the faces the fluid leaves through (empty:
        /// infer from `flow_axis`, the whole downstream box face). Named faces must all look out
        /// of one side of the bodies' box; the flow leaves only over their outline there, and
        /// other openings on that side are closed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outlet_faces: Vec<String>,
        /// Body-qualified inlet faces in `internal` mode; when not empty they replace
        /// `inlet_faces` (whose plain names resolve on body 0, or as `"<body id>::<face>"`).
        /// Sent only when not empty, so an older worker still takes every study without them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inlet_face_refs: Vec<WireFaceRef>,
        /// Body-qualified outlet faces in `internal` mode; when not empty they replace
        /// `outlet_faces` (whose plain names resolve on body 0, or as `"<body id>::<face>"`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outlet_face_refs: Vec<WireFaceRef>,
    },
}

/// How `initial_velocity_m_s` combines with `drop_height_m` in [`WireAnalysisType::DropTest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireDropVelocityMode {
    /// Add `initial_velocity_m_s` to the drop-height fall velocity `-sqrt(2 g h) * floor_normal`.
    #[default]
    AddToDropHeight,
    /// Replace `drop_height_m` with `initial_velocity_m_s` directly (`drop_height_m` is ignored).
    ReplaceDropHeight,
}

impl WireDropVelocityMode {
    /// The mode a drop test runs with: `mode` when given. Without one (a study or job from before
    /// `velocity_mode` existed) the older rule applies: a non-zero `initial_velocity_m_s`
    /// replaces the drop height ([`Self::ReplaceDropHeight`]), and a zero one leaves the fall
    /// from `drop_height_m` as it is ([`Self::AddToDropHeight`]).
    #[must_use]
    pub fn resolve(mode: Option<Self>, initial_velocity_m_s: [f64; 3]) -> Self {
        match mode {
            Some(mode) => mode,
            None if initial_velocity_m_s.iter().any(|&v| v != 0.0) => Self::ReplaceDropHeight,
            None => Self::AddToDropHeight,
        }
    }
}

/// The axis normal to a topology optimization's mirror-symmetry plane (Phase 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireSymmetryAxis {
    X,
    Y,
    Z,
}

/// Where the fluid of a CFD study flows (Phase 5A).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireFlowMode {
    /// A wind tunnel around the part: drag and lift on the body.
    #[default]
    External,
    /// Flow through the part's internal passages: pressure drop inlet to outlet.
    Internal,
}

/// The axis direction a CFD study's fluid enters along (Phase 5A).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireFlowAxis {
    #[default]
    PlusX,
    MinusX,
    PlusY,
    MinusY,
    PlusZ,
    MinusZ,
}

impl WireFlowAxis {
    /// Every flow axis, in `+X, -X, +Y, -Y, +Z, -Z` order.
    pub const ALL: [Self; 6] = [Self::PlusX, Self::MinusX, Self::PlusY, Self::MinusY, Self::PlusZ, Self::MinusZ];

    /// The unit vector of the flow direction.
    #[must_use]
    pub fn unit(self) -> [f64; 3] {
        match self {
            Self::PlusX => [1.0, 0.0, 0.0],
            Self::MinusX => [-1.0, 0.0, 0.0],
            Self::PlusY => [0.0, 1.0, 0.0],
            Self::MinusY => [0.0, -1.0, 0.0],
            Self::PlusZ => [0.0, 0.0, 1.0],
            Self::MinusZ => [0.0, 0.0, -1.0],
        }
    }

    /// Short label (`+X`, `-Y`, …).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::PlusX => "+X",
            Self::MinusX => "-X",
            Self::PlusY => "+Y",
            Self::MinusY => "-Y",
            Self::PlusZ => "+Z",
            Self::MinusZ => "-Z",
        }
    }

    /// Index of the axis the flow runs along (`0` X, `1` Y, `2` Z).
    #[must_use]
    pub fn axis_index(self) -> usize {
        match self {
            Self::PlusX | Self::MinusX => 0,
            Self::PlusY | Self::MinusY => 1,
            Self::PlusZ | Self::MinusZ => 2,
        }
    }
}

/// Default CFD inlet speed in metres per second.
#[must_use]
pub fn default_cfd_inlet_velocity() -> f64 {
    1.0
}

/// Default CFD fluid density: air at 20 °C, in kg/m³.
#[must_use]
pub fn default_cfd_density() -> f64 {
    1.204
}

/// Default CFD fluid dynamic viscosity: air at 20 °C, in Pa·s.
#[must_use]
pub fn default_cfd_viscosity() -> f64 {
    1.825e-5
}

/// Default CFD fluid thermal conductivity: air at 20 °C, in W/(m·K).
#[must_use]
pub fn default_cfd_conductivity() -> f64 {
    0.0257
}

/// Default CFD fluid specific heat: air at 20 °C, in J/(kg·K).
#[must_use]
pub fn default_cfd_specific_heat() -> f64 {
    1007.0
}

/// Default most pseudo-time steps of a CFD study.
#[must_use]
pub fn default_cfd_max_steps() -> u32 {
    10_000
}

/// Default CFD inlet temperature in degrees Celsius.
#[must_use]
pub fn default_cfd_inlet_temp_c() -> f64 {
    20.0
}

/// Riks arc-length continuation settings of a nonlinear static study (Phase 5B).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireArcLength {
    /// Spherical arc-length constraint (load and displacement); `false` is cylindrical
    /// (displacement only).
    #[serde(default)]
    pub spherical: bool,
    /// Load factor λ at which the continuation stops.
    #[serde(default = "default_arc_max_load_factor")]
    pub max_load_factor: f64,
}

impl Default for WireArcLength {
    fn default() -> Self {
        Self { spherical: false, max_load_factor: default_arc_max_load_factor() }
    }
}

/// Default load factor at which an arc-length continuation stops.
#[must_use]
pub fn default_arc_max_load_factor() -> f64 {
    1.0
}

/// Default free-fall height of a drop test, in metres.
#[must_use]
pub fn default_drop_height_m() -> f64 {
    1.0
}

/// Default floor normal of a drop test (and base direction of a random vibration study): `+Z`.
#[must_use]
pub fn default_floor_normal() -> [f64; 3] {
    [0.0, 0.0, 1.0]
}

/// Default starting clearance between a dropped part and the floor, in metres.
#[must_use]
pub fn default_floor_offset_m() -> f64 {
    0.0005
}

/// Default Coulomb friction coefficient of the drop test floor.
#[must_use]
pub fn default_floor_friction() -> f64 {
    0.2
}

/// Default simulated impact time of a drop test, in seconds.
#[must_use]
pub fn default_drop_duration_s() -> f64 {
    0.002
}

/// Default number of stored drop test frames.
#[must_use]
pub fn default_drop_frames() -> u32 {
    20
}

/// Default fraction of the critical time step of a drop test.
#[must_use]
pub fn default_drop_dt_scale() -> f64 {
    0.85
}

/// Default modal damping ratio ζ of a random vibration study.
#[must_use]
pub fn default_psd_damping() -> f64 {
    0.02
}

/// Default most modes a random vibration study superposes.
#[must_use]
pub fn default_psd_max_modes() -> u32 {
    15
}

/// Default kept volume fraction of a topology optimization study.
#[must_use]
pub fn default_topo_volume_fraction() -> f64 {
    0.40
}

/// Default SIMP penalization exponent of a topology optimization study.
#[must_use]
pub fn default_topo_penalty() -> f64 {
    3.0
}

/// Default most optimality-criteria iterations of a topology optimization study.
#[must_use]
pub fn default_topo_max_iterations() -> u32 {
    100
}

/// Default θ of a transient thermal study (backward Euler, unconditionally stable).
#[must_use]
pub fn default_theta() -> f64 {
    1.0
}

/// Default number of frequencies a harmonic study sweeps.
#[must_use]
pub fn default_harmonic_points() -> u32 {
    25
}

/// Default modal damping ratio ζ of a harmonic study.
#[must_use]
pub fn default_damping_ratio() -> f64 {
    0.02
}

/// Default first load increment of a nonlinear static study (fraction of the full load).
#[must_use]
pub fn default_initial_increment() -> f64 {
    0.25
}

/// Default maximum number of load increments of a nonlinear static study.
#[must_use]
pub fn default_max_increments() -> u32 {
    40
}

/// Default stress-free reference temperature of a thermal-stress study (degrees Celsius).
#[must_use]
pub fn default_reference_temp_c() -> f64 {
    20.0
}

/// Default number of modes a linear buckling study extracts.
#[must_use]
pub fn default_buckle_modes() -> u32 {
    4
}

/// Default number of modes a modal study extracts.
#[must_use]
pub fn default_modal_modes() -> u32 {
    6
}

impl WireAnalysisType {
    /// `true` for [`WireAnalysisType::Static`].
    #[must_use]
    pub fn is_static(&self) -> bool {
        matches!(self, Self::Static)
    }

    /// `true` for [`WireAnalysisType::Modal`].
    #[must_use]
    pub fn is_modal(&self) -> bool {
        matches!(self, Self::Modal { .. })
    }

    /// `true` for [`WireAnalysisType::Buckle`].
    #[must_use]
    pub fn is_buckle(&self) -> bool {
        matches!(self, Self::Buckle { .. })
    }

    /// `true` for [`WireAnalysisType::Thermal`] (pure heat conduction).
    #[must_use]
    pub fn is_thermal(&self) -> bool {
        matches!(self, Self::Thermal)
    }

    /// `true` for [`WireAnalysisType::ThermalStress`].
    #[must_use]
    pub fn is_thermal_stress(&self) -> bool {
        matches!(self, Self::ThermalStress { .. })
    }

    /// `true` for [`WireAnalysisType::TransientThermal`] (Phase 4C).
    #[must_use]
    pub fn is_transient_thermal(&self) -> bool {
        matches!(self, Self::TransientThermal { .. })
    }

    /// `true` for [`WireAnalysisType::Harmonic`] (Phase 4C).
    #[must_use]
    pub fn is_harmonic(&self) -> bool {
        matches!(self, Self::Harmonic { .. })
    }

    /// `true` for [`WireAnalysisType::TopologyOpt`] (Phase 5D).
    #[must_use]
    pub fn is_topology(&self) -> bool {
        matches!(self, Self::TopologyOpt { .. })
    }

    /// A topology optimization study with the default settings.
    #[must_use]
    pub fn topology_default() -> Self {
        Self::TopologyOpt {
            volume_fraction: default_topo_volume_fraction(),
            penalty: default_topo_penalty(),
            filter_radius_m: 0.0,
            max_iterations: default_topo_max_iterations(),
            preserve_bc_regions: true,
            symmetry_plane: None,
            crisp_edges: true,
            min_member_thickness_m: 0.0,
        }
    }

    /// `true` when the study solves a temperature field (steady or transient thermal, or
    /// thermal stress).
    #[must_use]
    pub fn uses_thermal(&self) -> bool {
        self.is_thermal() || self.is_thermal_stress() || self.is_transient_thermal()
    }

    /// `true` for [`WireAnalysisType::NonlinearStatic`] (Phase 4A).
    #[must_use]
    pub fn is_nonlinear(&self) -> bool {
        matches!(self, Self::NonlinearStatic { .. })
    }

    /// A nonlinear static study with the default increment settings.
    #[must_use]
    pub fn nonlinear_default() -> Self {
        Self::NonlinearStatic {
            nonlinear_geometry: default_true(),
            initial_increment: default_initial_increment(),
            max_increments: default_max_increments(),
            line_search: false,
            arc_length: None,
            preload_loads: Vec::new(),
        }
    }

    /// `true` for [`WireAnalysisType::DropTest`] (Phase 5B).
    #[must_use]
    pub fn is_drop_test(&self) -> bool {
        matches!(self, Self::DropTest { .. })
    }

    /// The velocity mode a drop test runs with ([`WireDropVelocityMode::resolve`]); `None` for
    /// other analyses.
    #[must_use]
    pub fn drop_velocity_mode(&self) -> Option<WireDropVelocityMode> {
        match self {
            Self::DropTest { velocity_mode, initial_velocity_m_s, .. } => Some(WireDropVelocityMode::resolve(*velocity_mode, *initial_velocity_m_s)),
            _ => None,
        }
    }

    /// The warning for a drop test that gives no `velocity_mode` but a non-zero initial velocity,
    /// which therefore replaces the drop height as older versions did (`None` otherwise).
    /// `study` names the study in the message.
    #[must_use]
    pub fn legacy_drop_velocity_warning(&self, study: &str) -> Option<String> {
        match self {
            Self::DropTest { velocity_mode: None, initial_velocity_m_s, .. }
                if WireDropVelocityMode::resolve(None, *initial_velocity_m_s) == WireDropVelocityMode::ReplaceDropHeight =>
            {
                Some(format!(
                    "Drop study `{study}` has no velocity_mode: its initial velocity replaces the drop height, as older versions did. Set velocity_mode to add_to_drop_height to add it to the fall instead."
                ))
            }
            _ => None,
        }
    }

    /// Write the resolved velocity mode into a drop test that gives none
    /// ([`WireDropVelocityMode::resolve`]), so what is stored says what runs. Returns the
    /// [`Self::legacy_drop_velocity_warning`] when the older rule (the initial velocity replaces
    /// the drop height) decided it; other analyses are unchanged.
    pub fn resolve_drop_velocity_mode(&mut self, study: &str) -> Option<String> {
        let warning = self.legacy_drop_velocity_warning(study);
        if let Self::DropTest { velocity_mode, initial_velocity_m_s, .. } = self {
            *velocity_mode = Some(WireDropVelocityMode::resolve(*velocity_mode, *initial_velocity_m_s));
        }
        warning
    }

    /// This analysis with any drop-test velocity mode resolved ([`Self::resolve_drop_velocity_mode`]).
    #[must_use]
    pub fn with_resolved_drop_velocity_mode(&self) -> Self {
        let mut resolved = self.clone();
        let _ = resolved.resolve_drop_velocity_mode("");
        resolved
    }

    /// `true` for [`WireAnalysisType::RandomVibration`] (Phase 5B).
    #[must_use]
    pub fn is_random_vibration(&self) -> bool {
        matches!(self, Self::RandomVibration { .. })
    }

    /// A drop test with the default settings (1 m onto a `+Z` floor).
    #[must_use]
    pub fn drop_test_default() -> Self {
        Self::DropTest {
            drop_height_m: default_drop_height_m(),
            initial_velocity_m_s: [0.0; 3],
            velocity_mode: Some(WireDropVelocityMode::AddToDropHeight),
            floor_normal: default_floor_normal(),
            floor_offset_m: default_floor_offset_m(),
            floor_friction: default_floor_friction(),
            duration_s: default_drop_duration_s(),
            frames: default_drop_frames(),
            dt_scale: default_drop_dt_scale(),
            nonlinear_geometry: default_true(),
        }
    }

    /// A random vibration study along `+Z` with the given PSD breakpoints.
    #[must_use]
    pub fn random_vibration_default(psd_table: Vec<[f64; 2]>) -> Self {
        Self::RandomVibration {
            direction: default_floor_normal(),
            damping_ratio: default_psd_damping(),
            psd_table,
            log_log: default_true(),
            max_modes: default_psd_max_modes(),
        }
    }

    /// `true` for [`WireAnalysisType::CfdFlow`] (Phase 5A).
    #[must_use]
    pub fn is_cfd(&self) -> bool {
        matches!(self, Self::CfdFlow { .. })
    }

    /// `true` for a CFD study that solves conjugate heat transfer (Phase 5A).
    #[must_use]
    pub fn is_cfd_thermal(&self) -> bool {
        matches!(self, Self::CfdFlow { thermal_coupling: true, .. })
    }

    /// An external-airflow CFD study with the default settings (air at 20 °C, 1 m/s along `+X`).
    #[must_use]
    pub fn cfd_default() -> Self {
        Self::CfdFlow {
            mode: WireFlowMode::External,
            flow_axis: WireFlowAxis::PlusX,
            inlet_velocity_m_s: default_cfd_inlet_velocity(),
            outlet_pressure_pa: 0.0,
            fluid_density_kg_m3: default_cfd_density(),
            fluid_viscosity_pa_s: default_cfd_viscosity(),
            fluid_conductivity_w_m_k: default_cfd_conductivity(),
            fluid_specific_heat_j_kg_k: default_cfd_specific_heat(),
            cell_size_m: 0.0,
            max_steps: default_cfd_max_steps(),
            thermal_coupling: false,
            inlet_temp_c: default_cfd_inlet_temp_c(),
            solid_heat_power_w: 0.0,
            turbulence: false,
            inlet_faces: Vec::new(),
            outlet_faces: Vec::new(),
            inlet_face_refs: Vec::new(),
            outlet_face_refs: Vec::new(),
        }
    }

    /// `true` when the study solves displacements and stresses (every kind but steady and
    /// transient pure thermal and CFD; harmonic included).
    #[must_use]
    pub fn uses_structural(&self) -> bool {
        !(self.is_thermal() || self.is_transient_thermal() || self.is_cfd())
    }
}

/// One extracted linear buckling mode (Phase 3B).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireBuckleModeInfo {
    /// 1-based mode number in ascending load-factor order.
    pub mode_number: usize,
    /// Buckling load factor (λ): the multiple of the applied loads at which this mode buckles.
    pub load_factor: f64,
}

/// Linear buckling results block of [`WireResultSummary`] (Phase 3B).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireBucklingSummary {
    /// Positive-load-factor modes in ascending order; frame `k` of the surface field is `modes[k]`.
    pub modes: Vec<WireBuckleModeInfo>,
    /// Negative load factors found: the part would buckle if the loads were reversed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub negative_load_factors: Vec<f64>,
    /// Spectral shift the solver used, when one was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<f64>,
    /// How many extracted load factors lie below `shift`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below_shift: Option<usize>,
    /// Always-shown caution that linear buckling over-predicts the real collapse load. (The name
    /// dates from an earlier wording; an upper bound is not conservative.)
    pub conservative_warning: String,
    /// Von Mises stress where the part buckles, at the first load factor (Pa).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_stress_pa: Option<f64>,
    /// [`Self::critical_stress_pa`] as a multiple of the yield strength there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_stress_to_yield: Option<f64>,
    /// Rough first load factor with yielding allowed for, given only when that lowers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_factor_with_yielding: Option<f64>,
}

impl WireBucklingSummary {
    /// `load_factor`, or the one with yielding allowed for when that is lower: the part is not
    /// expected to carry more, whichever mode it is.
    #[must_use]
    pub fn limited_by_yielding(&self, load_factor: f64) -> f64 {
        self.load_factor_with_yielding.filter(|l| l.is_finite() && *l < load_factor).unwrap_or(load_factor)
    }
}

/// One extracted vibration mode (Phase 3A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireModeInfo {
    /// 1-based mode number in ascending frequency order.
    pub mode_number: usize,
    pub frequency_hz: f64,
    /// Generalised eigenvalue `omega^2` in rad^2/s^2.
    pub eigenvalue: f64,
    /// Near-zero frequency mode of an under-constrained body.
    #[serde(default)]
    pub is_rigid_body: bool,
    /// Translational participation factors along X/Y/Z.
    pub participation: [f64; 3],
    /// Translational effective modal mass along X/Y/Z in kilograms.
    pub effective_mass_kg: [f64; 3],
    /// Effective mass as a fraction (0..1) of the total mass along X/Y/Z.
    pub effective_mass_ratio: [f64; 3],
    /// Rotational participation factors about X/Y/Z through the centre of mass.
    #[serde(default)]
    pub rotation_participation: [f64; 3],
    /// Rotational effective modal inertia about X/Y/Z.
    #[serde(default)]
    pub rotation_effective_mass: [f64; 3],
}

/// Modal results block of [`WireResultSummary`] (Phase 3A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireModalSummary {
    pub total_mass_kg: f64,
    /// Total translational mass seen along X/Y/Z in kilograms.
    pub total_mass_axis_kg: [f64; 3],
    pub center_of_mass_m: [f64; 3],
    pub modes: Vec<WireModeInfo>,
    /// Sum of effective-mass ratios over all extracted modes along X/Y/Z.
    pub cumulative_mass_ratio: [f64; 3],
    pub rigid_body_mode_count: usize,
    /// A geometry, discretization or eigensolver warning affects use of the frequencies
    /// in design decisions. Older workers that did not check this leave it absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_requires_review: Option<bool>,
}

/// Face-tagged closed boundary triangulation in SI metres, plus exact analytic surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireGeometry {
    /// Vertex positions in metres.
    pub positions_m: Vec<[f64; 3]>,
    /// Outward-oriented triangles indexing into `positions_m`.
    #[serde(rename = "triangles")]
    pub tri_indices: Vec<[u32; 3]>,
    /// Per-triangle face index into `faces`.
    pub tri_face: Vec<u32>,
    /// Per-face metadata, persistent SolidCraft name, and optional analytic surface.
    pub faces: Vec<WireFace>,
    /// CAD reference volume in m³ (for post-mesh parity checks).
    pub cad_volume_m3: Option<f64>,
    /// Absolute weld tolerance in metres.
    #[serde(default)]
    pub weld_distance_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFace {
    pub persistent_name: String,
    /// True when SolidCraft history naming fell back to geometric inference.
    #[serde(default)]
    pub inferred: bool,
    /// CAD reference face area in m² (for post-mesh parity checks).
    pub cad_area_m2: Option<f64>,
    pub analytic: Option<WireAnalyticSurface>,
}

/// Analytic surface primitives in SI metres (matching `fieldcraft_mesh::tet::geometry::AnalyticSurface`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAnalyticSurface {
    Plane { point_m: [f64; 3], normal: [f64; 3] },
    Cylinder { origin_m: [f64; 3], axis: [f64; 3], radius_m: f64 },
    Cone { apex_m: [f64; 3], axis: [f64; 3], half_angle_rad: f64 },
    Sphere { center_m: [f64; 3], radius_m: f64 },
    Torus { center_m: [f64; 3], axis: [f64; 3], major_m: f64, minor_m: f64 },
}

/// Isotropic engineering material in SI units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireMaterial {
    pub name: String,
    pub young_pa: f64,
    pub poisson: f64,
    #[serde(default)]
    pub density_kg_m3: Option<f64>,
    #[serde(default)]
    pub yield_pa: Option<f64>,
    /// Thermal conductivity in W/(m·K) (Phase 3D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conductivity_w_m_k: Option<f64>,
    /// Linear coefficient of thermal expansion in 1/K (Phase 3D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_expansion_1_k: Option<f64>,
    /// Material reference (stress-free) temperature in degrees Celsius (Phase 3D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_temp_c: Option<f64>,
    /// Linear isotropic hardening modulus `H` in pascals for von Mises plasticity (Phase 4A;
    /// `0.0` = perfectly plastic). Only nonlinear static studies use it; needs `yield_pa`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardening_modulus_pa: Option<f64>,
    /// Specific heat capacity `c_p` in J/(kg·K) (Phase 4C). Transient thermal studies need it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specific_heat_j_kg_k: Option<f64>,
}

impl WireMaterial {
    /// Whether the material is taken to have an endurance limit, a stress it survives for ever:
    /// steels, told by a Young's modulus of 180 to 220 GPa. Aluminium, titanium, copper alloys and
    /// plastics have none that tests have shown. Nickel and cobalt alloys share a steel's modulus and are
    /// not told apart. The worker applies the same rule.
    #[must_use]
    pub fn has_endurance_limit(&self) -> bool {
        (180e9..=220e9).contains(&self.young_pa)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireMeshSettings {
    /// Target element edge length in metres (`None` = automatic).
    #[serde(default)]
    pub target_size_m: Option<f64>,
    /// Quadratic Tet10 (recommended) vs linear Tet4.
    #[serde(default = "default_true")]
    pub quadratic: bool,
    #[serde(default = "default_max_tets")]
    pub max_tets: usize,
    /// Minimum element layers through thin walls (`None` = mesher default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers_through_thickness: Option<f64>,
    /// Local element-size refinements bound to persistent face names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_sizes: Vec<WireLocalMeshSize>,
}

impl Default for WireMeshSettings {
    fn default() -> Self {
        Self { target_size_m: None, quadratic: true, max_tets: default_max_tets(), layers_through_thickness: None, local_sizes: Vec::new() }
    }
}

/// A local target element size (metres) on the faces it names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireLocalMeshSize {
    pub name: String,
    #[serde(default)]
    pub face_names: Vec<String>,
    /// Body-qualified faces (multi-body jobs); when not empty these replace `face_names`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub face_refs: Vec<WireFaceRef>,
    pub target_size_m: f64,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

fn default_max_tets() -> usize {
    500_000
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireConstraint {
    Fixed {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
    },
    Displacement {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        /// Prescribed displacement in metres (`None` = free).
        values_m: [Option<f64>; 3],
    },
    /// Zero normal displacement; the faces slide freely in their own plane.
    Frictionless {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
    },
    /// Mirror symmetry: zero displacement along the face normal (`normal` = inferred when `None`).
    Symmetry {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        normal: Option<[f64; 3]>,
    },
    /// Cylindrical support in local radial / axial / tangential directions (metres; `None` = free).
    Cylindrical {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_m: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radial_m: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axial_m: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tangential_m: Option<f64>,
    },
    /// Prescribed temperature in degrees Celsius on the faces (thermal studies, Phase 3D).
    Temperature {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        temperature_c: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireLoad {
    /// Total force distributed over faces in newtons (converted to uniform face traction = F / A).
    ForceOnFaces {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        force_n: [f64; 3],
    },
    /// Uniform pressure in pascals (positive pushing inward against outward normal).
    Pressure {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        pressure_pa: f64,
    },
    /// Body gravity acceleration in m/s².
    Gravity { name: String, acceleration_m_s2: [f64; 3] },
    /// Force and moment acting at a remote point (`None` = the faces' centroid), carried by the faces.
    RemoteLoad {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        point_m: Option<[f64; 3]>,
        #[serde(default)]
        force_n: [f64; 3],
        #[serde(default)]
        moment_n_m: [f64; 3],
    },
    /// Bearing (pin) load spread over the loaded half of a cylindrical bore.
    BearingLoad {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_m: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis: Option<[f64; 3]>,
        force_n: [f64; 3],
    },
    /// Body spin about an axis through `point_m`, in rad/s.
    Centrifugal { name: String, angular_velocity_rad_s: f64, point_m: [f64; 3], axis: [f64; 3] },
    /// Uniform heat flux into the faces in W/m² (positive heats the part; Phase 3D).
    HeatFlux {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        flux_w_m2: f64,
    },
    /// Convection to an ambient fluid: film coefficient in W/(m²·K), ambient in °C (Phase 3D).
    Convection {
        name: String,
        #[serde(default)]
        face_names: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        face_refs: Vec<WireFaceRef>,
        film_w_m2_k: f64,
        ambient_temp_c: f64,
    },
    /// Volumetric heat generation in W/m³ (`body` = every body when `None`; Phase 3D).
    HeatGeneration {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<u32>,
        power_w_m3: f64,
    },
}

impl WireConstraint {
    /// The constraint's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            WireConstraint::Fixed { name, .. }
            | WireConstraint::Displacement { name, .. }
            | WireConstraint::Frictionless { name, .. }
            | WireConstraint::Symmetry { name, .. }
            | WireConstraint::Cylindrical { name, .. }
            | WireConstraint::Temperature { name, .. } => name,
        }
    }

    /// The persistent face names the constraint is bound to (body 0 of a multi-body study).
    #[must_use]
    pub fn face_names(&self) -> &[String] {
        match self {
            WireConstraint::Fixed { face_names, .. }
            | WireConstraint::Displacement { face_names, .. }
            | WireConstraint::Frictionless { face_names, .. }
            | WireConstraint::Symmetry { face_names, .. }
            | WireConstraint::Cylindrical { face_names, .. }
            | WireConstraint::Temperature { face_names, .. } => face_names,
        }
    }

    /// The body-qualified face references the constraint is bound to, as given (may be empty).
    #[must_use]
    pub fn face_refs(&self) -> &[WireFaceRef] {
        match self {
            WireConstraint::Fixed { face_refs, .. }
            | WireConstraint::Displacement { face_refs, .. }
            | WireConstraint::Frictionless { face_refs, .. }
            | WireConstraint::Symmetry { face_refs, .. }
            | WireConstraint::Cylindrical { face_refs, .. }
            | WireConstraint::Temperature { face_refs, .. } => face_refs,
        }
    }

    /// Mutable access to the constraint's face names and body-qualified face references.
    pub fn faces_mut(&mut self) -> (&mut Vec<String>, &mut Vec<WireFaceRef>) {
        match self {
            WireConstraint::Fixed { face_names, face_refs, .. }
            | WireConstraint::Displacement { face_names, face_refs, .. }
            | WireConstraint::Frictionless { face_names, face_refs, .. }
            | WireConstraint::Symmetry { face_names, face_refs, .. }
            | WireConstraint::Cylindrical { face_names, face_refs, .. }
            | WireConstraint::Temperature { face_names, face_refs, .. } => (face_names, face_refs),
        }
    }

    /// The faces the constraint is bound to: `face_refs` when given, otherwise `face_names` on
    /// body 0.
    #[must_use]
    pub fn resolved_face_refs(&self) -> Vec<WireFaceRef> {
        resolve_face_refs(self.face_refs(), self.face_names())
    }

    /// `true` for thermal boundary conditions (prescribed temperature).
    #[must_use]
    pub fn is_thermal(&self) -> bool {
        matches!(self, WireConstraint::Temperature { .. })
    }
}

impl WireLoad {
    /// The load's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            WireLoad::ForceOnFaces { name, .. }
            | WireLoad::Pressure { name, .. }
            | WireLoad::Gravity { name, .. }
            | WireLoad::RemoteLoad { name, .. }
            | WireLoad::BearingLoad { name, .. }
            | WireLoad::Centrifugal { name, .. }
            | WireLoad::HeatFlux { name, .. }
            | WireLoad::Convection { name, .. }
            | WireLoad::HeatGeneration { name, .. } => name,
        }
    }

    /// The persistent face names the load acts on (empty for body loads).
    #[must_use]
    pub fn face_names(&self) -> &[String] {
        match self {
            WireLoad::ForceOnFaces { face_names, .. }
            | WireLoad::Pressure { face_names, .. }
            | WireLoad::RemoteLoad { face_names, .. }
            | WireLoad::BearingLoad { face_names, .. }
            | WireLoad::HeatFlux { face_names, .. }
            | WireLoad::Convection { face_names, .. } => face_names,
            WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } | WireLoad::HeatGeneration { .. } => &[],
        }
    }

    /// The body-qualified face references the load acts on, as given (empty for body loads).
    #[must_use]
    pub fn face_refs(&self) -> &[WireFaceRef] {
        match self {
            WireLoad::ForceOnFaces { face_refs, .. }
            | WireLoad::Pressure { face_refs, .. }
            | WireLoad::RemoteLoad { face_refs, .. }
            | WireLoad::BearingLoad { face_refs, .. }
            | WireLoad::HeatFlux { face_refs, .. }
            | WireLoad::Convection { face_refs, .. } => face_refs,
            WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } | WireLoad::HeatGeneration { .. } => &[],
        }
    }

    /// Mutable access to the load's face names and body-qualified face references (`None` for
    /// body loads: gravity, centrifugal, heat generation).
    pub fn faces_mut(&mut self) -> Option<(&mut Vec<String>, &mut Vec<WireFaceRef>)> {
        match self {
            WireLoad::ForceOnFaces { face_names, face_refs, .. }
            | WireLoad::Pressure { face_names, face_refs, .. }
            | WireLoad::RemoteLoad { face_names, face_refs, .. }
            | WireLoad::BearingLoad { face_names, face_refs, .. }
            | WireLoad::HeatFlux { face_names, face_refs, .. }
            | WireLoad::Convection { face_names, face_refs, .. } => Some((face_names, face_refs)),
            WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } | WireLoad::HeatGeneration { .. } => None,
        }
    }

    /// The faces the load acts on: `face_refs` when given, otherwise `face_names` on body 0
    /// (empty for body loads).
    #[must_use]
    pub fn resolved_face_refs(&self) -> Vec<WireFaceRef> {
        resolve_face_refs(self.face_refs(), self.face_names())
    }

    /// `true` for thermal loads (heat flux, convection, heat generation).
    #[must_use]
    pub fn is_thermal(&self) -> bool {
        matches!(self, WireLoad::HeatFlux { .. } | WireLoad::Convection { .. } | WireLoad::HeatGeneration { .. })
    }
}

impl WireLocalMeshSize {
    /// The faces the size applies to: `face_refs` when given, otherwise `face_names` on body 0.
    #[must_use]
    pub fn resolved_face_refs(&self) -> Vec<WireFaceRef> {
        resolve_face_refs(&self.face_refs, &self.face_names)
    }
}

/// `refs` when not empty, otherwise every name in `names` on body 0.
fn resolve_face_refs(refs: &[WireFaceRef], names: &[String]) -> Vec<WireFaceRef> {
    if refs.is_empty() { names.iter().map(|n| WireFaceRef { body: 0, face: n.clone() }).collect() } else { refs.to_vec() }
}

/// One solid body in a multi-body assembly job (SI units).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireBody {
    /// World/display identifier for diagnostics, face tags, and per-body summaries.
    pub id: String,
    pub geometry: WireGeometry,
    pub material: WireMaterial,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<WireMeshSettings>,
    /// Thin-wall shell idealization of this body (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<WireShellSection>,
}

/// Body-qualified face reference in a multi-body `WireJob` (or, in a stored [`FeaStudy`], an
/// index into [`FeaStudy::bodies`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub struct WireFaceRef {
    /// 0-based index into `WireJob.bodies`.
    pub body: u32,
    pub face: String,
}

/// Bonded mortar tie between two non-matching body surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTie {
    pub name: String,
    pub main: Vec<WireFaceRef>,
    pub secondary: Vec<WireFaceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_tolerance_m: Option<f64>,
}

/// Unilateral (no-tension) penalty contact between two body surfaces (Phase 4A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireContact {
    pub name: String,
    pub main: Vec<WireFaceRef>,
    pub secondary: Vec<WireFaceRef>,
    /// Coulomb friction coefficient (`0.0` = frictionless).
    #[serde(default)]
    pub friction: f64,
    /// Multiplier on the automatic penalty stiffness (`None` = 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub penalty_scale: Option<f64>,
}

/// Mean-stress correction applied to the alternating stress of a fatigue (S–N) evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMeanStressCorrection {
    /// No correction: the alternating stress alone.
    None,
    /// Goodman line (`σa/Se + σm/Sut = 1`).
    #[default]
    Goodman,
    /// Gerber parabola (`σa/Se + (σm/Sut)² = 1`).
    Gerber,
    /// Soderberg line against the yield strength (`σa/Se + σm/Sy = 1`).
    Soderberg,
    /// Smith–Watson–Topper: `σeq = √(σa (σa + σm))`. Needs no strength value.
    SmithWatsonTopper,
}

/// One point of a measured S–N curve: the fully reversed (`R = -1`) stress amplitude that breaks a
/// smooth specimen after `cycles` cycles.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireSnPoint {
    pub cycles: f64,
    pub amplitude_pa: f64,
}

/// Scatter of the tests behind an S–N curve and the share of parts that must outlive the result.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireFatigueScatter {
    /// Standard deviation of `log10` of the life about the curve.
    pub log_life_sd: f64,
    /// Share of parts that must reach the design life, in percent (50 to 99.99).
    pub survival_percent: f64,
    /// Number of failures behind the curve and its standard deviation. When given, the design curve
    /// also allows for so few tests, with 95% confidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u32>,
}

/// Material group whose published Neuber lengths a notch allowance uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireNotchMaterial {
    /// Carbon and low-alloy steel.
    Steel,
    /// Wrought aluminium alloy, heat treated (T tempers).
    AluminiumHeatTreated,
    /// Wrought aluminium alloy, annealed or strain hardened (O and H tempers).
    AluminiumStrainHardened,
}

/// Default load ratio `R = σmin / σmax` of a fatigue evaluation: fully reversed.
#[must_use]
pub fn default_load_ratio() -> f64 {
    -1.0
}

/// Default cycle count at the endurance limit (the S–N knee).
#[must_use]
pub fn default_endurance_cycles() -> f64 {
    1e6
}

/// Default design life (cycles) a fatigue evaluation checks against.
#[must_use]
pub fn default_design_cycles() -> f64 {
    1e6
}

/// The sources of stress that keep their set value while the others go through the load cycle: the
/// amplitude then comes from the others alone, and the constant ones add to the mean stress.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireFatigueConstant {
    /// Names of the mechanical loads that stay constant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loads: Vec<String>,
    /// Names of the supports whose set movement stays constant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<String>,
    /// The temperature change of a thermal stress study stays constant.
    #[serde(default, skip_serializing_if = "is_false")]
    pub temperature: bool,
}

/// The surface of the part, which lowers the endurance limit of smooth polished specimens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FatigueSurface {
    /// Polished, or the endurance limit already allows for the surface: it is used as entered.
    Polished,
    Ground,
    /// Machined or cold drawn.
    Machined,
    HotRolled,
    Forged,
}

/// High-cycle fatigue (S–N) settings: the constant-amplitude load cycle scales the solved
/// stress between `R · σ` and `σ` (Phase 5C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireFatigueConfig {
    /// Load ratio `R`: the cycle runs between the solved load and `R` times it (`-1`: fully
    /// reversed, `0`: zero-based).
    #[serde(default = "default_load_ratio")]
    pub load_ratio: f64,
    /// Ultimate tensile strength `Sut` (Pa).
    pub ultimate_pa: f64,
    /// Endurance limit `Se` (Pa) reached at `endurance_cycles`.
    pub endurance_pa: f64,
    /// Cycles at the endurance limit (the S–N knee).
    #[serde(default = "default_endurance_cycles")]
    pub endurance_cycles: f64,
    /// Design life (cycles) the damage and fatigue safety factor refer to.
    #[serde(default = "default_design_cycles")]
    pub design_cycles: f64,
    /// Mean-stress correction.
    #[serde(default)]
    pub mean_stress: WireMeanStressCorrection,
    /// A measured fully reversed S–N curve, cycles ascending and amplitude descending. When not
    /// empty it replaces the line assumed from `ultimate_pa` and `endurance_pa`; amplitudes at or
    /// below `endurance_pa` still live for ever, and `endurance_cycles` is not used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sn_curve: Vec<WireSnPoint>,
    /// Lowers the curve, a median one, to a design curve that a chosen share of parts outlives.
    /// Every result then comes from the design curve, with the median life beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scatter: Option<WireFatigueScatter>,
    /// Also estimate the life with Neuber's allowance for small notches in this material group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notch_material: Option<WireNotchMaterial>,
    /// Which loads stay constant while the others go through the load cycle. Absent: nothing was said
    /// about it, so all rise and fall together, with a warning. Present and empty: none stays constant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constant: Option<WireFatigueConstant>,
    /// The surface of the part. The program lowers `endurance_pa` by it before it solves and sends no
    /// surface to the worker. Absent in studies stored before: `endurance_pa` is used as entered, with
    /// a warning if it looks like a polished specimen's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<FatigueSurface>,
}

/// Per-body fatigue (S–N) result summary for multi-body assemblies (evaluated using each body's
/// own material properties before aggregating assembly minimums).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFatigueBodySummary {
    pub body_name: String,
    /// Higher of the two endpoint stresses in this body when the cycle check is present.
    pub max_von_mises_pa: f64,
    pub max_stress_amplitude_pa: f64,
    pub min_cycles: f64,
    pub max_damage: f64,
    /// Fatigue safety factor for this body evaluated at `design_cycles` under proportional
    /// load-cycle scaling.
    pub min_safety_factor: f64,
    /// Separate infinite-life endurance safety factor for this body, when computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endurance_safety_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_pa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uts_pa: Option<f64>,
}

/// The most damaged point of a fatigue evaluation. Lives use the display cap `1e9` for an infinite
/// life, like [`WireFatigueSummary::min_life_cycles`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFatigueGoverning {
    /// Where it is, in metres.
    pub position_m: [f64; 3],
    /// Von Mises stress of the cycle's amplitude tensor.
    pub amplitude_pa: f64,
    /// Tensile mean stress the correction used: the larger of the mean tensor's trace and its
    /// largest principal stress, `0` when both are compressive.
    pub mean_pa: f64,
    /// Trace of the mean stress tensor (negative: compressive on balance, which earns no credit).
    pub mean_trace_pa: f64,
    /// Equivalent fully reversed amplitude read on the S–N curve.
    pub equivalent_pa: f64,
    /// Life if every stress were 10% higher.
    pub life_at_110_percent_cycles: f64,
    /// Shortest life from the unaveraged stresses of any element of this body (solids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unaveraged_life_cycles: Option<f64>,
    /// Life with the mean stress lowered by local yielding, when the cycle's elastic peak exceeds
    /// the yield strength. An estimate beside the elastic life, never used for the verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_relaxed_life_cycles: Option<f64>,
}

/// The shortest life when small notches count for less than their elastic peak stress (Neuber's
/// length with the constants of NASA TM X-54535). An estimate beside [`WireFatigueSummary::min_life_cycles`],
/// never used for the verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFatigueNotchEstimate {
    /// Shortest life over the surface (`1e9` = infinite).
    pub life_cycles: f64,
    /// Design-life safety factor at that point.
    pub safety_factor: f64,
    /// Where it is, in metres.
    pub position_m: [f64; 3],
    /// Stress used over elastic stress at the most damaged point of the plain evaluation.
    pub stress_factor: f64,
    /// Notch radius read from the stress gradient there; absent without a notch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notch_radius_m: Option<f64>,
}

/// Highest von Mises stress over both ends of the cycle, including loads that stay constant.
/// Each material is checked at its own peak, even when another body governs fatigue life.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFatigueCycle {
    pub max_von_mises_pa: f64,
    pub exceeds_yield: bool,
    pub reaches_ultimate: bool,
    pub requires_review: bool,
}

impl WireFatigueCycle {
    /// A numerical life estimate does not qualify a part when the stress or cycle is in doubt.
    #[must_use]
    pub fn diagnostic(&self) -> bool {
        self.requires_review || self.exceeds_yield || self.reaches_ultimate || !self.max_von_mises_pa.is_finite()
    }
}

/// Fatigue (S–N) results of a solve with [`WireJob::fatigue`] (Phase 5C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFatigueSummary {
    /// Older results have only the static endpoint in the enclosing summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<WireFatigueCycle>,
    pub load_ratio: f64,
    pub mean_stress: WireMeanStressCorrection,
    /// Shortest predicted life over the part in cycles (`1e9` = infinite life: a display cap,
    /// set when [`Self::infinite_life`]; a finite life is reported as computed and can exceed it
    /// only when the endurance knee `N_e` does). Read [`Self::infinite_life`], not this value,
    /// to tell an infinite life.
    pub min_life_cycles: f64,
    /// Largest Miner damage `design_cycles / N` over the part (`0` for an infinite life,
    /// whatever the design life).
    pub max_damage: f64,
    /// Lowest fatigue safety factor evaluated at `design_cycles` under proportional load-cycle
    /// scaling (`min_fatigue_sf >= 1.0` iff `min_life_cycles >= design_cycles` and
    /// `max_damage <= 1.0`; kept separate from [`Self::endurance_safety_factor`]).
    pub min_fatigue_sf: f64,
    pub design_cycles: f64,
    /// Every point of the part is at or below the endurance limit, and every body's material has one
    /// ([`WireMaterial::has_endurance_limit`]).
    pub infinite_life: bool,
    /// The cycles `S_e` is known at, when a body's material has no proven endurance limit. At or below
    /// `S_e` its life is only known to be longer than this: a life of exactly this value, here or in
    /// the other lives of this block, means "longer than" ([`Self::longer_than`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_beyond_cycles: Option<f64>,
    /// Separate infinite-life endurance margin (protocol v4+; kept distinct from design-life
    /// [`Self::min_fatigue_sf`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endurance_safety_factor: Option<f64>,
    /// Per-body fatigue results evaluated with each body's own material properties (protocol v4+).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body_results: Vec<WireFatigueBodySummary>,
    /// The most damaged point; absent from workers without [`CAP_FATIGUE_SIGNED_STRESS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub governing: Option<WireFatigueGoverning>,
    /// Shortest life on the median curve, when [`WireFatigueConfig::scatter`] made
    /// `min_life_cycles` a design life (`1e9` = infinite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_life_cycles: Option<f64>,
    /// Life with the allowance for small notches, when [`WireFatigueConfig::notch_material`] asked
    /// for it and the solved stress allows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notch_estimate: Option<WireFatigueNotchEstimate>,
}

impl WireFatigueSummary {
    /// Whether `life`, one of this block's lives, is only known to be longer than its value.
    #[must_use]
    pub fn longer_than(&self, life: f64) -> bool {
        self.life_beyond_cycles == Some(life)
    }
}

/// Thin-wall shell idealization of a body (Phase 5C): the listed faces (one skin or the
/// mid-surface of each wall) solved as shell elements of `thickness_m`. The solve needs them:
/// an empty or closed face list is refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireShellSection {
    /// The faces that form the shell (empty: every face of the body).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub face_names: Vec<String>,
    /// Shell thickness (m).
    pub thickness_m: f64,
    /// Mid-surface offset as a share of the thickness (`0`: centred, `±0.5`: on a skin).
    #[serde(default)]
    pub offset: f64,
}

/// Per-body result summary for multi-body assemblies (zero cross-body stress averaging).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireBodySummary {
    pub id: String,
    pub node_count: usize,
    pub element_count: usize,
    pub max_displacement_m: f64,
    pub max_von_mises_pa: f64,
    pub min_safety_factor: Option<f64>,
    /// Lowest temperature on this body in °C (thermal studies, Phase 3D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_temperature_c: Option<f64>,
    /// Highest temperature on this body in °C (thermal studies, Phase 3D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_temperature_c: Option<f64>,
}

/// Default contact search tolerance of `fea-worker suggest-ties` (metres).
#[must_use]
pub fn default_suggest_tolerance_m() -> f64 {
    1e-4
}

/// `<dir>/suggest_request.json` of `fea-worker suggest-ties <dir>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireSuggestTiesRequest {
    pub protocol_version: u32,
    pub bodies: Vec<WireBody>,
    #[serde(default = "default_suggest_tolerance_m")]
    pub tolerance_m: f64,
}

/// One face pair of two bodies that touch (a candidate [`WireTie`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTieSuggestion {
    pub main: WireFaceRef,
    pub secondary: WireFaceRef,
    pub main_body_id: String,
    pub secondary_body_id: String,
    pub gap_m: f64,
    pub overlap_area_m2: f64,
    pub exact: bool,
}

/// `<dir>/suggestions.json` written by `fea-worker suggest-ties <dir>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireSuggestTiesResponse {
    pub protocol_version: u32,
    pub suggestions: Vec<WireTieSuggestion>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireLimits {
    #[serde(default)]
    pub max_threads: Option<usize>,
    #[serde(default)]
    pub max_dofs: Option<usize>,
    #[serde(default)]
    pub max_factor_entries: Option<usize>,
}

/// Machine-readable failure classification returned by `fea-worker` in `results/error.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorCode {
    ProtocolMismatch,
    UnknownFace,
    EmptyBoundaryFace,
    UnderConstrained,
    SingularMatrix,
    MeshQuality,
    LimitExceeded,
    InvalidInput,
    Cancelled,
    Internal,
}

/// Structured error payload written to `results/error.json` when `fea-worker` fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireError {
    pub protocol_version: u32,
    pub code: WireErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub free_motions: Vec<String>,
}

/// Coarse execution stage reported on stdout as NDJSON by `fea-worker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireStage {
    Validating,
    Meshing,
    Assembling,
    Solving,
    RecoveringStress,
    WritingResults,
}

/// Live progress update emitted as one JSON line per event on `fea-worker` stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireProgress {
    pub stage: WireStage,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f32>,
}

/// Compact summary written to `results/summary.json` by `fea-worker` and returned to CLI/MCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireResultSummary {
    pub protocol_version: u32,
    pub job_id: String,
    pub study_id: String,
    pub node_count: usize,
    pub element_count: usize,
    pub dof_count: usize,
    pub equation_count: usize,
    pub factor_entries: usize,
    pub mesh_volume_m3: f64,
    pub cad_volume_error_rel: Option<f64>,
    pub min_scaled_jacobian: f64,
    pub straightened_edges: usize,
    pub unsnapped_vertices: usize,
    pub max_displacement_m: f64,
    pub max_von_mises_pa: f64,
    pub min_safety_factor: Option<f64>,
    pub applied_force_n: [f64; 3],
    pub reaction_force_n: [f64; 3],
    /// Relative force equilibrium error normalized by gross load scale
    /// ([`Self::equilibrium_force_scale_n`]), or `0.0` when the load scale is zero.
    pub equilibrium_error_rel: f64,
    pub strain_energy_j: f64,
    pub mesh_elapsed_ms: u64,
    pub solve_elapsed_ms: u64,
    pub warnings: Vec<String>,
    /// Remarks that do not question a result (absent from older workers).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Optional relative filename of the exterior surface result field (`surface_field.bin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_field_file: Option<String>,
    #[serde(default)]
    pub surface_max_von_mises_pa: f64,
    #[serde(default)]
    pub stress_is_nodal_averaged: bool,
    #[serde(default)]
    pub worker_fingerprint: String,
    /// Volume-mesh quality statistics (Phase 2D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_quality: Option<WireMeshQuality>,
    /// Whether displacement needs review independently of local stress. Missing evidence cannot qualify a displacement limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement_requires_review: Option<bool>,
    /// Geometry, contact or deformation assumptions need review even if consecutive meshes agree.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stress_requires_review: bool,
    /// Inter-element stress-jump error indicator (Phase 2D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stress_jump: Option<WireStressJumpStats>,
    /// Relative filename of the volume mesh written when [`WireJob::export_volume_vtu`] is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_vtu_file: Option<String>,
    /// Modal results (Phase 3A); absent for static solves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<WireModalSummary>,
    /// Linear buckling results (Phase 3B); absent for static and modal solves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buckling: Option<WireBucklingSummary>,
    /// Per-body results of a multi-body assembly (left out for a single body).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body_summaries: Vec<WireBodySummary>,
    /// Steady thermal results (Phase 3D); absent for non-thermal solves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal: Option<WireThermalSummary>,
    /// Nonlinear static results (Phase 4A); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonlinear: Option<WireNonlinearSummary>,
    /// Transient thermal results (Phase 4C); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_thermal: Option<WireTransientThermalSummary>,
    /// Harmonic frequency response results (Phase 4C); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmonic: Option<WireHarmonicSummary>,
    /// Fatigue (S–N) results (Phase 5C); absent unless the job asked for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatigue: Option<WireFatigueSummary>,
    /// Relative filename of the volume result field (`volume_field.bin`, `FXVF` v1) used for
    /// filled section cuts (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_field_file: Option<String>,
    /// SIMP topology optimization results (Phase 5D); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<WireTopologySummary>,
    /// Explicit-dynamics drop test results (Phase 5B); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_test: Option<WireDropSummary>,
    /// Random vibration (PSD) results (Phase 5B); absent for every other analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psd: Option<WirePsdSummary>,
    /// CFD airflow and conjugate heat transfer results (Phase 5A); absent for every other
    /// analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfd: Option<WireCfdSummary>,
    /// Absolute resultant force residual `|F_applied + F_reaction|` in N (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equilibrium_force_residual_n: Option<f64>,
    /// Gross force scale used to normalize [`Self::equilibrium_error_rel`] in N (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equilibrium_force_scale_n: Option<f64>,
    /// Relative moment equilibrium error `|M_applied + M_reaction| / M_scale` (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moment_equilibrium_error_rel: Option<f64>,
    /// Absolute resultant moment residual `|M_applied + M_reaction|` in N·m (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moment_equilibrium_residual_n_m: Option<f64>,
}

/// One traced CFD streamline (Phase 5A): points in metres with the local fluid speed at each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireStreamline {
    pub points_m: Vec<[f64; 3]>,
    /// Fluid speed at each point in metres per second (same length as `points_m`).
    pub speed_m_s: Vec<f64>,
}

/// CFD airflow and conjugate heat transfer results block of [`WireResultSummary`] (Phase 5A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireCfdSummary {
    pub mode: WireFlowMode,
    /// Cells of the Cartesian grid along X, Y and Z.
    pub grid_dims: [usize; 3],
    /// Grid cell size in metres.
    pub cell_size_m: f64,
    /// Grid cells holding fluid.
    pub fluid_cells: usize,
    /// Pseudo-time steps run.
    pub steps_run: u64,
    /// The stopping test passed. With `convergence.averaged`, this means that
    /// time averages settled. The instantaneous flow may still be changing.
    pub steady_converged: bool,
    /// Actual Smagorinsky model use, including automatic activation. Absent in older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smagorinsky_enabled: Option<bool>,
    pub max_velocity_m_s: f64,
    pub mean_inlet_pressure_pa: f64,
    pub mean_outlet_pressure_pa: f64,
    /// Mean inlet minus mean outlet pressure in pascals.
    pub pressure_drop_pa: f64,
    /// Fluid force on the part along the flow direction in newtons.
    pub drag_force_n: f64,
    /// Magnitude of the force perpendicular to the flow, in newtons. For direction see `total_force_n`.
    pub lift_force_n: f64,
    /// Signed X, Y and Z components of the total fluid force on the part in newtons.
    pub total_force_n: [f64; 3],
    /// Reynolds number of the flow: on a duct's hydraulic diameter, or on the widest extent across
    /// the flow of the largest body or group of bodies close together.
    pub reynolds_number: f64,
    /// Lowest temperature in the fluid or solid in degrees Celsius (thermal coupling only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_temperature_c: Option<f64>,
    /// Highest temperature in the fluid or solid in degrees Celsius (thermal coupling only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_temperature_c: Option<f64>,
    /// Hottest solid temperature in degrees Celsius (thermal coupling only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_solid_temperature_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streamlines: Vec<WireStreamline>,
    /// Why the flow run stopped and each monitored quantity's final
    /// residual. Absent from older workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convergence: Option<WireCfdConvergence>,
    /// With heat (CHT): how many times the fluid's conductivity was raised. New solves use the
    /// real air conductivity and leave this `None`, so the field is absent from their output;
    /// only results saved by older workers may carry a factor above 1. A raise thickens the
    /// thermal boundary layer and so overstates the heat the air takes from the part: the part's
    /// temperature rise above the inlet comes out too small, and those part temperatures are
    /// indicative only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fluid_conductivity_factor: Option<f64>,
}

impl WireCfdSummary {
    /// Whether convergence was checked on time averages. Older cached runs may lack a record.
    #[must_use]
    pub fn time_averaged(&self) -> Option<bool> {
        self.convergence.as_ref().map(|r| r.averaged)
    }

    /// Whether the part temperatures are indicative only: an older result whose fluid
    /// conductivity was raised ([`WireCfdSummary::fluid_conductivity_factor`] above 1), so the
    /// part runs cooler than it would. New solves leave the factor `None`, so this is `false`.
    #[must_use]
    pub fn solid_temperature_indicative(&self) -> bool {
        self.fluid_conductivity_factor.is_some_and(|f| f > 1.0)
    }
}

/// Why a CFD run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireCfdStopReason {
    /// The monitored quantities or their time averages met the convergence criterion.
    Steady,
    /// The step limit was reached before convergence.
    StepLimit,
}

/// The last relative change of a monitored quantity over complete intervals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireCfdResidual {
    /// The monitored quantity. A tunnel compares the total force vector
    /// over short windows, or drag and side force over longer intervals.
    /// Side-force change is a fraction of the earlier total force.
    pub quantity: String,
    pub value: f64,
    /// Steps per comparison interval when different from the record's
    /// window. A ringing force may need a longer mean than velocity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_steps: Option<u64>,
}

/// The convergence record of a CFD run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireCfdConvergence {
    pub stop_reason: WireCfdStopReason,
    /// Tolerance on relative changes in the monitored quantities or their time averages.
    pub tolerance: f64,
    /// Steps per comparison interval unless overridden on a residual.
    pub window_steps: u64,
    /// `true` when the residuals measure changes in running averages. The instantaneous
    /// flow can continue to fluctuate after those averages converge.
    #[serde(default, skip_serializing_if = "is_false")]
    pub averaged: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub residuals: Vec<WireCfdResidual>,
}

impl WireCfdConvergence {
    /// An acoustic oscillation can require a longer average for the force
    /// than for velocity. Older reports carry only the common interval.
    #[must_use]
    pub fn force_interval_override(&self) -> Option<u64> {
        self.residuals.iter().find(|x| x.quantity == "total force vector")?.window_steps
    }

    /// The residual furthest from settling (the largest; a non-finite one first).
    #[must_use]
    pub fn largest_residual(&self) -> Option<&WireCfdResidual> {
        self.residuals.iter().fold(None, |best: Option<&WireCfdResidual>, r| match best {
            Some(b) if !(r.value > b.value || (r.value.is_nan() && !b.value.is_nan())) => Some(b),
            _ => Some(r),
        })
    }
}

/// The state of a drop test at one stored output time (Phase 5B).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireDropHistoryPoint {
    pub time_s: f64,
    pub max_displacement_m: f64,
    pub max_von_mises_pa: f64,
    pub kinetic_energy_j: f64,
    pub internal_energy_j: f64,
    /// Total normal force between the part and the floor, in newtons.
    pub contact_force_n: f64,
}

/// Explicit-dynamics drop test results block of [`WireResultSummary`] (Phase 5B). Surface frame
/// `k` is the state at `history[k]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireDropSummary {
    /// Launch or impact speed magnitude in m/s (kept for backward compatibility; see
    /// [`Self::launch_speed_m_s`], [`Self::observed_impact_speed_m_s`] and
    /// [`Self::floor_contact_detected`] for unambiguous release vs contact speeds).
    pub impact_velocity_m_s: f64,
    /// Simulated time, in seconds.
    pub duration_s: f64,
    /// Explicit time increments taken.
    pub increments: u64,
    /// Smallest time increment used, in seconds.
    pub min_dt_s: f64,
    pub peak_von_mises_pa: f64,
    pub peak_displacement_m: f64,
    pub peak_contact_force_n: f64,
    /// Largest rigid-body deceleration of the part, in multiples of standard gravity.
    pub peak_deceleration_g: f64,
    /// `|E_end - E_start| / E_start` over kinetic, internal and dissipated energy.
    pub energy_balance_rel: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<WireDropHistoryPoint>,
    /// Initial velocity magnitude at release / impact-start in m/s (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_speed_m_s: Option<f64>,
    /// Observed speed magnitude at first actual floor contact in m/s (`Some(v)` only when floor
    /// contact occurred; `None` when no contact occurred during the simulated interval).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_impact_speed_m_s: Option<f64>,
    /// `true` when actual floor contact occurred during the simulated interval.
    #[serde(default)]
    pub floor_contact_detected: bool,
}

impl WireDropSummary {
    /// Index into [`WireDropSummary::history`] (and so the surface frame) of the largest von
    /// Mises stress; `None` for an empty history.
    #[must_use]
    pub fn peak_stress_index(&self) -> Option<usize> {
        let finite = |v: f64| if v.is_finite() { v } else { f64::NEG_INFINITY };
        self.history.iter().enumerate().max_by(|(_, a), (_, b)| finite(a.max_von_mises_pa).total_cmp(&finite(b.max_von_mises_pa))).map(|(i, _)| i)
    }
}

/// Random vibration (PSD) results block of [`WireResultSummary`] (Phase 5B). Surface frame 0 is
/// the 1σ (RMS) response and frame 1 the 3σ peak.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WirePsdSummary {
    /// Unit base excitation direction.
    pub direction: [f64; 3],
    /// Modes superposed.
    pub modes_used: usize,
    /// RMS of the input acceleration PSD, in g.
    pub input_rms_g: f64,
    pub max_disp_1sigma_m: f64,
    pub max_disp_3sigma_m: f64,
    pub max_von_mises_1sigma_pa: f64,
    pub max_von_mises_3sigma_pa: f64,
    /// Natural frequency of each superposed mode, in hertz.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modal_frequencies_hz: Vec<f64>,
    /// RMS modal coordinate of each superposed mode (same order as the frequencies).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modal_rms: Vec<f64>,
}

/// Surface frame of a random vibration result holding the 1σ (RMS) response.
pub const PSD_FRAME_1SIGMA: usize = 0;
/// Surface frame of a random vibration result holding the 3σ peak response.
pub const PSD_FRAME_3SIGMA: usize = 1;

/// SIMP topology optimization results block of [`WireResultSummary`] (Phase 5D). Surface frame
/// `k` carries the node-averaged [`FIELD_DENSITY`] after iteration `k` (frame 0 is the uniform
/// start); the last frame is the final layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTopologySummary {
    /// The kept volume fraction asked for.
    pub volume_fraction_target: f64,
    /// The kept volume fraction of the final layout.
    pub volume_fraction_achieved: f64,
    /// SIMP penalization exponent used.
    pub penalty: f64,
    /// Sensitivity filter radius used, in metres (the auto-picked one when the study asked for auto).
    pub filter_radius_m: f64,
    /// Compliance (twice the strain energy, J) of the uniform starting layout.
    pub compliance_initial_j: f64,
    /// Compliance of the final layout.
    pub compliance_final_j: f64,
    /// Optimality-criteria iterations run.
    pub iterations: u32,
    /// The density change fell under the tolerance, or a crisp-edged design's compliance stopped
    /// changing at full sharpness, before the iteration limit.
    pub converged: bool,
    /// Compliance after each iteration (J), first to the delivered design. The first half of a long
    /// run reads low, because partly dense material counts as stiffer there. When a run that did not
    /// settle delivers an earlier, stiffer iterate (with a warning), the history ends there, so it
    /// can be shorter than `iterations + 1` and its last value is `compliance_final_j`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compliance_history_j: Vec<f64>,
    /// Grey measure `M_n = 4 Σ V ρ (1 − ρ) / Σ V` of the final layout over its optimized (not
    /// preserved) elements: `0` all solid or void, `1` all half-dense. Absent from older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grey_measure: Option<f64>,
    /// Final Heaviside projection sharpness `β` of a crisp-edged layout; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_beta: Option<f64>,
    /// Compliance of the whole part with all of its material kept (J). Absent from older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compliance_solid_j: Option<f64>,
    /// The final layout cut out and solved again as a plain part. Absent from older results and
    /// when the shape does not hold together (a warning says why).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_shape: Option<WireTopologyShape>,
}

/// The cut-out shape of a topology optimization, solved with the study's supports and loads:
/// elements of density `0.5` and over at the material's full stiffness, nothing where the others
/// were.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTopologyShape {
    /// Compliance of the shape (J).
    pub compliance_j: f64,
    /// Largest displacement in the shape (m).
    pub max_displacement_m: f64,
    /// Volume of the shape over the volume of the part.
    pub volume_fraction: f64,
}

impl WireTopologySummary {
    /// Stiffness gained over the uniform start, in percent (`(C0 / C - 1) * 100`), when both
    /// compliances are finite and positive.
    #[must_use]
    pub fn stiffness_gain_pct(&self) -> Option<f64> {
        let (c0, c) = (self.compliance_initial_j, self.compliance_final_j);
        (c0.is_finite() && c.is_finite() && c0 > 0.0 && c > 0.0).then(|| (c0 / c - 1.0) * 100.0)
    }

    /// Stiffness of the final shape over the whole part's (`1` = as stiff), when both were solved.
    #[must_use]
    pub fn shape_stiffness_ratio(&self) -> Option<f64> {
        let (solid, shape) = (self.compliance_solid_j?, self.final_shape.as_ref()?.compliance_j);
        (solid.is_finite() && shape.is_finite() && solid > 0.0 && shape > 0.0).then(|| solid / shape)
    }
}

/// Temperature range of the part at one stored time of a transient thermal solve (Phase 4C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTimeTempPoint {
    pub time_s: f64,
    pub min_temperature_c: f64,
    pub max_temperature_c: f64,
}

/// Transient thermal results block of [`WireResultSummary`] (Phase 4C). The surface frames are
/// the stored times (thinned evenly to at most [`MAX_SURFACE_FRAMES`], each labelled `t = …`);
/// the last frame is the final time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireTransientThermalSummary {
    pub end_time_s: f64,
    /// The time increment the study asked for in seconds (`TransientThermal::dt_s`). The solver
    /// divides the end time into `step_count` equal increments, so the increment it actually
    /// took is [`Self::actual_dt_s`].
    pub dt_s: f64,
    pub initial_temp_c: f64,
    /// Number of time increments solved.
    pub step_count: usize,
    /// Lowest temperature in °C at the end time (the final state only, not over the history).
    pub min_temperature_c: f64,
    /// Highest temperature in °C at the end time (the final state only, not over the history).
    pub max_temperature_c: f64,
    /// One point per saved time, from `t = 0` to the end time: every solved increment when
    /// `history.len() == step_count + 1`, otherwise the solver kept every few increments of a
    /// large model (always the first and the last).
    pub history: Vec<WireTimeTempPoint>,
    /// The time increment the solver actually took in seconds: `end_time_s / step_count`, equal
    /// steps (absent from older workers, which also stepped this way).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_dt_s: Option<f64>,
    /// Lowest temperature in °C at any saved time from `t = 0` to the end time (the minimum of
    /// `history[..].min_temperature_c`, the initial state included). Absent from older workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall_min_temperature_c: Option<f64>,
    /// Highest temperature in °C at any saved time from `t = 0` to the end time (the maximum of
    /// `history[..].max_temperature_c`, the initial state included). Absent from older workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall_max_temperature_c: Option<f64>,
}

/// Response at one frequency of a harmonic sweep (Phase 4C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireHarmonicPoint {
    pub frequency_hz: f64,
    /// Largest displacement amplitude over the part in metres.
    pub max_amplitude_m: f64,
    /// Phase of that largest amplitude relative to the load, in degrees.
    pub phase_deg: f64,
}

/// Harmonic frequency response results block of [`WireResultSummary`] (Phase 4C). Surface frame
/// `k` is the amplitude at `sweep[k]` (labelled `f = …`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireHarmonicSummary {
    pub start_hz: f64,
    pub stop_hz: f64,
    pub damping_ratio: f64,
    /// Frequency of the largest amplitude in the sweep (the resonance peak).
    pub peak_frequency_hz: f64,
    pub peak_amplitude_m: f64,
    pub sweep: Vec<WireHarmonicPoint>,
}

/// One converged load increment of a nonlinear static solve (Phase 4A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireIncrementPoint {
    /// Fraction of the full applied load reached (0..=1).
    pub load_factor: f64,
    pub max_displacement_m: f64,
    pub max_von_mises_pa: f64,
    pub reaction_force_mag_n: f64,
    /// Newton iterations this increment took to converge.
    pub iterations: usize,
}

/// Per-pair result of a unilateral contact (Phase 4A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireContactSummary {
    pub name: String,
    /// Secondary nodes in contact at the final increment.
    pub closed_nodes: usize,
    /// Secondary nodes that stayed open (a gap) at the final increment.
    pub open_nodes: usize,
    pub max_pressure_pa: f64,
    /// Total normal contact force in newtons.
    pub normal_force_n: f64,
    /// Largest remaining penalty penetration in metres.
    pub max_penetration_m: f64,
}

/// Nonlinear static results block of [`WireResultSummary`] (Phase 4A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireNonlinearSummary {
    pub nonlinear_geometry: bool,
    pub converged_increments: usize,
    pub total_iterations: usize,
    pub cutbacks: usize,
    /// Load factor of the last converged increment (`1.0` when the full load was reached).
    pub final_load_factor: f64,
    /// Largest equivalent plastic strain (PEEQ, dimensionless).
    pub max_plastic_strain: f64,
    /// One point per converged increment. The surface frames are these increments (thinned
    /// evenly to at most [`MAX_SURFACE_FRAMES`], each labelled `λ = …`); the last frame is the
    /// final state and carries every field.
    pub history: Vec<WireIncrementPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<WireContactSummary>,
}

/// Net steady-state heat transfer across one named physical thermal boundary or source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireBoundaryHeatFlow {
    pub name: String,
    /// Net heat transfer in watts (positive = heat into the solid, negative = heat out of the
    /// solid).
    pub net_heat_w: f64,
}

/// Steady thermal results block of [`WireResultSummary`] (Phase 3D).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireThermalSummary {
    pub min_temperature_c: f64,
    pub max_temperature_c: f64,
    /// Largest heat-flux magnitude in W/m².
    pub max_heat_flux_w_m2: f64,
    /// Net heat entering the solid across physical boundaries and volumetric sources in W (sum of
    /// positive net per-boundary heat transfers, not raw canceling nodal reaction sums).
    pub total_heat_in_w: f64,
    /// Net heat leaving the solid across physical boundaries and volumetric sinks in W (sum of
    /// magnitudes of negative net per-boundary heat transfers, not raw canceling nodal sums).
    pub total_heat_out_w: f64,
    /// Relative steady heat imbalance `|in - out| / max(in, out)` (`0.0` when
    /// [`Self::heat_flow_negligible`] is `true`).
    pub heat_balance_error_rel: f64,
    /// The study's stress-free reference temperature of a thermal-stress solve (°C): the
    /// fallback for a body whose material sets no `reference_temp_c` of its own. The value each
    /// body actually used is in [`Self::body_reference_temps_c`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_temp_c: Option<f64>,
    /// The effective stress-free temperature of each body of a thermal-stress solve (°C), in
    /// body order (`WireJob::bodies`, or one entry for a single-body job): the body material's
    /// own `reference_temp_c` when set, otherwise the study's [`Self::reference_temp_c`]. Empty
    /// for every other study and from older workers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body_reference_temps_c: Vec<f64>,
    /// Absolute steady heat balance residual `|total_heat_in_w - total_heat_out_w|` in W
    /// (protocol v4+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat_balance_abs_w: Option<f64>,
    /// `true` when net heat flow is indistinguishable from zero (e.g. uniform-temperature body
    /// with no sources), so relative heat imbalance should not be treated as a mesh warning.
    #[serde(default)]
    pub heat_flow_negligible: bool,
    /// Net heat transfer per named physical thermal boundary / source (protocol v4+).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boundary_heat_flows: Vec<WireBoundaryHeatFlow>,
}

impl WireHarmonicSummary {
    /// Index into [`WireHarmonicSummary::sweep`] (and so the surface frame) of the resonance
    /// peak: the sweep point nearest [`WireHarmonicSummary::peak_frequency_hz`], or the largest
    /// amplitude when the peak frequency is not finite. `None` for an empty sweep.
    #[must_use]
    pub fn peak_index(&self) -> Option<usize> {
        let finite = |v: f64| if v.is_finite() { v } else { f64::NEG_INFINITY };
        if self.peak_frequency_hz.is_finite() {
            let gap = |p: &WireHarmonicPoint| {
                let d = (p.frequency_hz - self.peak_frequency_hz).abs();
                if d.is_finite() { d } else { f64::INFINITY }
            };
            self.sweep.iter().enumerate().min_by(|(_, a), (_, b)| gap(a).total_cmp(&gap(b))).map(|(i, _)| i)
        } else {
            self.sweep.iter().enumerate().max_by(|(_, a), (_, b)| finite(a.max_amplitude_m).total_cmp(&finite(b.max_amplitude_m))).map(|(i, _)| i)
        }
    }
}

/// Volume-mesh quality statistics reported by `fea-worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireMeshQuality {
    pub min_scaled_jacobian: f64,
    pub mean_scaled_jacobian: f64,
    pub min_dihedral_deg: f64,
    pub max_dihedral_deg: f64,
    pub min_radius_ratio: f64,
    /// Elements with a near-zero dihedral angle (flat "sliver" tetrahedra).
    pub sliver_count: usize,
    /// Elements whose scaled Jacobian is at or below zero.
    pub inadmissible_count: usize,
    /// Element counts per scaled-Jacobian bin: `<0.2`, `0.2..0.4`, `0.4..0.6`, `0.6..0.8`, `>=0.8`.
    pub jacobian_bins: [usize; 5],
}

/// Inter-element stress-jump error indicator: how far the unaveraged element stresses disagree
/// across shared faces (large jumps mark an under-resolved mesh or a singularity).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireStressJumpStats {
    pub max_jump_pa: f64,
    /// Largest jump relative to the peak averaged von Mises stress.
    pub max_jump_rel: f64,
    pub rms_jump_rel: f64,
    /// Where the largest jump sits (metres).
    pub max_jump_pos_m: [f64; 3],
    /// CAD faces next to the largest jump, if it sits on the boundary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub max_jump_faces: Vec<String>,
    pub max_unaveraged_von_mises_pa: f64,
}

/// What the available numerical evidence says about the reported safety factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyStatus {
    /// A raw result for inspection only.
    Diagnostic,
    /// No floor contact was observed during the simulated interval.
    NoContact,
    /// The study lacks data needed to assess the margin.
    Unavailable,
    /// The result met the numerical convergence criteria for the study.
    Converged,
    /// Refinement or uncertainty checks left the margin unresolved.
    Unresolved,
    /// A probable stress singularity prevents a meaningful margin.
    Singular,
}

/// The application's interpretation of a safety factor. Numerical convergence alone
/// does not establish physical validity or design safety.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SafetyAssessment {
    pub status: SafetyStatus,
    /// Why the application assigned this status.
    pub reason: String,
    /// Raw factor for diagnosis only, when available.
    pub diagnostic_safety_factor: Option<f64>,
}

/// One drop-test solve in the mesh and time refinement study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImpactRun {
    /// Corresponding mesh level (`Coarse`, `Medium` or `Fine`).
    pub mesh_label: String,
    /// Effective mesh target used for this run, in metres.
    pub target_size_m: f64,
    pub element_count: usize,
    pub node_count: usize,
    /// Time step scale supplied to the explicit integrator.
    pub dt_scale: f64,
    /// Actual integration steps, independent of the number of saved frames.
    pub increments: u64,
    pub min_dt_s: f64,
    pub duration_s: f64,
    /// Relative energy balance error, independent of the peak stress checks.
    pub energy_balance_rel: f64,
    pub peak_von_mises_pa: f64,
    /// Raw minimum over the model for this run, for diagnosis only.
    pub min_safety_factor: Option<f64>,
    pub floor_contact_detected: bool,
    pub peak_contact_force_n: f64,
    /// Per-body peaks and mesh counts for comparison across runs.
    pub bodies: Vec<WireBodySummary>,
    pub solve_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Independent time and mesh refinement checks for a drop test at fixed duration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImpactConvergence {
    /// Three time step scales on each of three meshes.
    pub runs: Vec<ImpactRun>,
    pub time_converged: bool,
    pub mesh_converged: bool,
    /// Largest relative change in peak stress or displacement across time refinements.
    pub time_peak_change_rel: f64,
    /// Largest relative change in peak stress or displacement across mesh refinements.
    pub mesh_peak_change_rel: f64,
    /// Observed minimum and maximum of the runs' whole-model safety factors before uncertainty.
    pub safety_factor_range: Option<[f64; 2]>,
    /// The estimated uncertainty reaches the decision threshold.
    pub threshold_ambiguous: bool,
}

/// Outcome of a 3-level mesh convergence study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConvergenceVerdict {
    /// Displacement and tracked stress met the study's refinement criteria.
    Converged,
    /// Still changing: refine further before trusting the stress.
    Refining,
    /// Displacement settled while stress keeps climbing with refinement: a stress singularity.
    ProbablySingular,
}

/// One mesh level of a convergence study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConvergenceLevel {
    /// `Coarse`, `Medium` or `Fine`.
    pub label: String,
    pub target_size_m: f64,
    pub element_count: usize,
    pub node_count: usize,
    pub dof_count: usize,
    pub max_displacement_m: f64,
    /// Von Mises stress at the tracked target (probe point, face or global peak).
    pub tracked_von_mises_pa: f64,
    pub global_max_von_mises_pa: f64,
    pub max_unaveraged_von_mises_pa: f64,
    /// Relative maximum stress jump (`0.0` when the worker did not report one).
    pub stress_jump_rel: f64,
    pub min_scaled_jacobian: f64,
    pub solve_hash: String,
    pub elapsed_ms: u64,
    /// The warnings raised on this mesh, even when refinement later resolves them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub stress_requires_review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement_requires_review: Option<bool>,
}

/// Report of a 3-level (Coarse / Medium / Fine) mesh convergence study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConvergenceReport {
    pub study_id: String,
    pub body: String,
    /// What was tracked: a probe point, a face, or `None` for the global peak.
    pub tracked_target: Option<String>,
    pub levels: Vec<ConvergenceLevel>,
    /// Per-run evidence for a drop test with independent time and mesh refinement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<ImpactConvergence>,
    /// `|u_fine - u_medium| / u_fine`.
    pub disp_change_rel: f64,
    /// `|s_fine - s_medium| / s_fine` for the tracked stress.
    pub stress_change_rel: f64,
    pub verdict: ConvergenceVerdict,
    /// The study withheld the headline safety factor. See `explanation` for the reason.
    pub safety_factor_withheld: bool,
    /// `yield / s_fine` when not withheld and the material has a yield strength.
    pub safety_factor: Option<f64>,
    pub explanation: String,
}

pub const SURFACE_FIELD_MAGIC: [u8; 4] = *b"FXSF";
/// The newest `FXSF` version, v3: v2 plus each frame's numeric [`SurfaceFrame::value`] and
/// [`SurfaceFrame::sample_index`] (a flags byte, an `f64` and a `u32` after the frame label).
/// [`WireSurfaceField::to_bytes`] writes v3 only when some frame carries either, and otherwise
/// writes [`SURFACE_FIELD_VERSION_V2`] byte for byte as before. Both versions are read; v1 blobs
/// are refused (caches are keyed on the worker fingerprint and re-solve).
pub const SURFACE_FIELD_VERSION: u32 = 3;
/// `FXSF` v2: named per-frame scalar fields, CAD face names and element perimeter edges, each
/// frame identified by its text label only.
pub const SURFACE_FIELD_VERSION_V2: u32 = 2;
pub const MAX_SURFACE_VERTICES: usize = 10_000_000;
pub const MAX_SURFACE_TRIANGLES: usize = 20_000_000;
pub const MAX_SURFACE_EDGES: usize = 30_000_000;
pub const MAX_SURFACE_FACES: usize = 1_000_000;
pub const MAX_SURFACE_FIELDS: usize = 64;
pub const MAX_SURFACE_FRAMES: usize = 256;
pub const MAX_SURFACE_STRING_BYTES: usize = 4096;

/// Byte length of the fixed `FXSF` header.
const SURFACE_HEADER_BYTES: usize = 28;

/// Standard frame-0 field names written by `fea-worker`.
pub const FIELD_VON_MISES_AVG: &str = "von_mises_avg";
pub const FIELD_VON_MISES_UNAVG: &str = "von_mises_unavg";
pub const FIELD_PRINCIPAL_MAX: &str = "principal_max";
pub const FIELD_PRINCIPAL_MIN: &str = "principal_min";
pub const FIELD_DISP_MAG: &str = "disp_mag";
pub const FIELD_DISP_X: &str = "disp_x";
pub const FIELD_DISP_Y: &str = "disp_y";
pub const FIELD_DISP_Z: &str = "disp_z";
/// Phase 3D thermal surface fields (°C and W/m²).
pub const FIELD_TEMPERATURE: &str = "temperature";
pub const FIELD_HEAT_FLUX_MAG: &str = "heat_flux_mag";
pub const FIELD_HEAT_FLUX_X: &str = "heat_flux_x";
pub const FIELD_HEAT_FLUX_Y: &str = "heat_flux_y";
pub const FIELD_HEAT_FLUX_Z: &str = "heat_flux_z";
/// Equivalent plastic strain (PEEQ, dimensionless, `""`) at each [`FieldLocation::Node`].
pub const FIELD_PLASTIC_STRAIN: &str = "plastic_strain";
/// Contact pressure (`"Pa"`) at each [`FieldLocation::TriangleCorner`]. Zero outside secondary
/// faces. If multiple pairs cover the same face, each corner carries their maximum pressure.
/// Older nodal fields cannot distinguish adjacent faces at a shared node.
pub const FIELD_CONTACT_PRESSURE: &str = "contact_pressure";

// Phase 5C fatigue (S–N) fields.
/// `log10` of the predicted life in cycles (Node).
pub const FIELD_FATIGUE_LOG_LIFE: &str = "fatigue_log_life";
/// Miner damage `design_cycles / N` (Node).
pub const FIELD_FATIGUE_DAMAGE: &str = "fatigue_damage";
/// Fatigue safety factor at the design life (Node).
pub const FIELD_FATIGUE_SF: &str = "fatigue_sf";
/// Node-averaged SIMP pseudo-density (`0.0` void .. `1.0` solid), Phase 5D topology optimization.
pub const FIELD_DENSITY: &str = "density";
/// Filtered design density `ρ̃` at the nodes of a crisp-edged topology result (`FXVF` only): the
/// layout is `ρ̄ = H(ρ̃)`, the smoothed Heaviside projection with threshold
/// [`TOPOLOGY_PROJECTION_ETA`], so `ρ̄ ≥ t` is `ρ̃ ≥ H⁻¹(t)` with `ρ̃` interpolated smoothly.
pub const FIELD_DENSITY_FILTERED: &str = "density_filtered";
/// Threshold `η` of a crisp-edged topology optimization's Heaviside projection.
pub const TOPOLOGY_PROJECTION_ETA: f64 = 0.5;
/// Final sharpness `β` of a crisp-edged topology optimization's Heaviside projection (its
/// continuation doubles `β` from `1` up to this; runs under ten iterations end below it).
pub const TOPOLOGY_PROJECTION_BETA_MAX: f64 = 64.0;
/// A topology optimization's filter radius is at least this multiple of its minimum member
/// thickness.
pub const TOPOLOGY_THICKNESS_TO_RADIUS: f64 = 1.0;
/// Fluid speed magnitude in m/s (Phase 5A CFD).
pub const FIELD_VELOCITY_MAG: &str = "velocity_mag";
/// Fluid velocity components in m/s (`"m/s"`, CFD `FXVF` only; zero inside solids).
pub const FIELD_VELOCITY_X: &str = "velocity_x";
pub const FIELD_VELOCITY_Y: &str = "velocity_y";
pub const FIELD_VELOCITY_Z: &str = "velocity_z";
/// Fluid gauge pressure in Pa (Phase 5A CFD).
pub const FIELD_PRESSURE: &str = "pressure";

/// Where the values of a [`NamedScalarField`] live on the surface mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FieldLocation {
    /// One value per exterior surface vertex (`values.len() == positions_m.len()`).
    Node = 0,
    /// Three values per display triangle (`values.len() == tri_indices.len() * 3`).
    TriangleCorner = 1,
}

impl FieldLocation {
    /// Decodes the wire byte; any byte other than `0` or `1` is refused.
    #[must_use]
    pub fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Node),
            1 => Some(Self::TriangleCorner),
            _ => None,
        }
    }

    /// Number of values a field at this location carries on a surface with `nv` vertices and
    /// `nt` display triangles.
    #[must_use]
    pub fn value_count(self, nv: usize, nt: usize) -> Option<usize> {
        match self {
            Self::Node => Some(nv),
            Self::TriangleCorner => nt.checked_mul(3),
        }
    }
}

/// One named scalar result field (SI units given by `unit`).
#[derive(Debug, Clone, PartialEq)]
pub struct NamedScalarField {
    pub name: String,
    pub unit: String,
    pub location: FieldLocation,
    pub min_val: f32,
    pub max_val: f32,
    pub values: Vec<f32>,
}

impl NamedScalarField {
    /// The three corner values of display triangle `tri` (whose vertex indices are `corners`).
    #[must_use]
    pub fn corner_values(&self, tri: usize, corners: [u32; 3]) -> Option<[f32; 3]> {
        match self.location {
            FieldLocation::Node => {
                Some([*self.values.get(corners[0] as usize)?, *self.values.get(corners[1] as usize)?, *self.values.get(corners[2] as usize)?])
            }
            FieldLocation::TriangleCorner => {
                let base = tri.checked_mul(3)?;
                Some([*self.values.get(base)?, *self.values.get(base + 1)?, *self.values.get(base + 2)?])
            }
        }
    }
}

/// One result frame over the shared surface mesh.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SurfaceFrame {
    /// Display text of the frame (`"204.0 Hz"`, `"t = 12.00 s"`, …): distinct within a series
    /// but rounded, so identify a frame by [`Self::value`] or [`Self::sample_index`] when present.
    pub label: String,
    /// Nodal displacement vectors in SI metres (`[ux, uy, uz]`, len == `positions_m.len()`).
    pub displacements_m: Vec<[f32; 3]>,
    pub max_displacement_m: f32,
    pub fields: Vec<NamedScalarField>,
    /// The frame's exact position in its series, in SI units (finite; `FXSF` v3): the frequency
    /// in Hz of a harmonic sweep frame or the natural frequency in Hz of a modal mode; the time
    /// in s of a transient thermal or drop-test frame; the load factor λ of a nonlinear
    /// increment or the buckling load factor of a buckling mode (dimensionless); the iteration
    /// number of a topology snapshot. `None` for a single-state frame (static, steady thermal,
    /// thermal stress, CFD, the random-vibration σ levels, the final topology result) and in
    /// every `FXSF` v2 blob.
    pub value: Option<f64>,
    /// 0-based index of the sample this frame shows in the study's full series, which differs
    /// from the frame index once frames are thinned (`FXSF` v3): into
    /// `WireHarmonicSummary::sweep`, `WireTransientThermalSummary::history`,
    /// `WireNonlinearSummary::history`, `WireModalSummary::modes`, `WireBucklingSummary::modes`
    /// or the drop test's saved samples. `None` when the frame has no such sample and in every
    /// `FXSF` v2 blob.
    pub sample_index: Option<u32>,
}

/// `FXSF` v3 frame flag bit: [`SurfaceFrame::value`] is present.
const FRAME_HAS_VALUE: u8 = 1;
/// `FXSF` v3 frame flag bit: [`SurfaceFrame::sample_index`] is present.
const FRAME_HAS_SAMPLE_INDEX: u8 = 2;

/// Compact exterior boundary surface mesh + FEA result frames in SI units (`surface_field.bin`).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSurfaceField {
    /// Undeformed exterior vertex positions in SI metres (`[x, y, z]`).
    pub positions_m: Vec<[f32; 3]>,
    /// Outward-oriented linear display triangles (Tet10 boundary faces subdivided 1 -> 4).
    pub tri_indices: Vec<[u32; 3]>,
    /// Per-triangle CAD face index (into `face_names`).
    pub tri_face: Vec<u32>,
    /// Persistent SolidCraft CAD face names indexed by `tri_face`.
    pub face_names: Vec<String>,
    /// Unique element boundary perimeter edges `[v0, v1]` (excluding internal 1->4 subdivision edges).
    pub element_edges: Vec<[u32; 2]>,
    /// Result frames (frame 0 = static solve; future-proofs modal eigenmodes).
    pub frames: Vec<SurfaceFrame>,
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn count_u32(what: &str, n: usize, max: usize) -> Result<u32, String> {
    if n > max {
        return Err(format!("surface field {what} count {n} exceeds limit {max}"));
    }
    u32::try_from(n).map_err(|_| format!("surface field {what} count {n} does not fit in u32"))
}

fn put_str(out: &mut Vec<u8>, what: &str, s: &str) -> Result<(), String> {
    let len = count_u32(&format!("{what} byte"), s.len(), MAX_SURFACE_STRING_BYTES)?;
    put_u32(out, len);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Bounds-checked little-endian cursor over an untrusted blob.
struct Reader<'a> {
    bytes: &'a [u8],
    off: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.off)
    }

    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], String> {
        let end = self.off.checked_add(n).ok_or_else(|| format!("surface field offset overflow reading {what}"))?;
        let slice = self.bytes.get(self.off..end).ok_or_else(|| format!("surface field truncated reading {what} at byte {}", self.off))?;
        self.off = end;
        Ok(slice)
    }

    fn u8(&mut self, what: &str) -> Result<u8, String> {
        Ok(self.take(1, what)?.first().copied().unwrap_or(0))
    }

    fn word(&mut self, what: &str) -> Result<[u8; 4], String> {
        let s = self.take(4, what)?;
        let mut w = [0u8; 4];
        w.copy_from_slice(s);
        Ok(w)
    }

    fn u32(&mut self, what: &str) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.word(what)?))
    }

    fn f32(&mut self, what: &str) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.word(what)?))
    }

    fn f64(&mut self, what: &str) -> Result<f64, String> {
        let s = self.take(8, what)?;
        let mut w = [0u8; 8];
        w.copy_from_slice(s);
        Ok(f64::from_le_bytes(w))
    }

    fn count(&mut self, what: &str, max: usize) -> Result<usize, String> {
        let n = self.u32(what)? as usize;
        if n > max {
            return Err(format!("surface field {what} {n} exceeds limit {max}"));
        }
        Ok(n)
    }

    /// Refuses a declared array of `n` items of `item_bytes` each when fewer bytes remain, so a
    /// hostile header cannot make the reader allocate gigabytes before hitting EOF.
    fn ensure(&self, n: usize, item_bytes: usize, what: &str) -> Result<(), String> {
        let need = n.checked_mul(item_bytes).ok_or_else(|| format!("surface field {what} size overflow"))?;
        if need > self.remaining() {
            return Err(format!("surface field truncated: {what} needs {need} bytes, {} remain", self.remaining()));
        }
        Ok(())
    }

    fn vec3s(&mut self, n: usize, what: &str) -> Result<Vec<[f32; 3]>, String> {
        self.ensure(n, 12, what)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push([self.f32(what)?, self.f32(what)?, self.f32(what)?]);
        }
        Ok(out)
    }

    fn f32s(&mut self, n: usize, what: &str) -> Result<Vec<f32>, String> {
        self.ensure(n, 4, what)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.f32(what)?);
        }
        Ok(out)
    }

    fn string(&mut self, what: &str) -> Result<String, String> {
        let len = self.count(&format!("{what} byte length"), MAX_SURFACE_STRING_BYTES)?;
        let raw = self.take(len, what)?;
        std::str::from_utf8(raw).map(str::to_owned).map_err(|_| format!("surface field {what} is not valid UTF-8"))
    }
}

impl WireSurfaceField {
    /// Frame 0 (the static solve), when present.
    #[must_use]
    pub fn frame0(&self) -> Option<&SurfaceFrame> {
        self.frames.first()
    }

    /// Frame `idx` (0 = static solve or first mode), when present.
    #[must_use]
    pub fn frame(&self, idx: usize) -> Option<&SurfaceFrame> {
        self.frames.get(idx)
    }

    /// The field called `name` in frame `frame_idx`.
    #[must_use]
    pub fn field(&self, frame_idx: usize, name: &str) -> Option<&NamedScalarField> {
        self.frames.get(frame_idx)?.fields.iter().find(|f| f.name == name)
    }

    /// Peak nodal-averaged von Mises stress over the surface (frame 0 `von_mises_avg`), else `0.0`.
    #[must_use]
    pub fn max_von_mises_pa(&self) -> f32 {
        self.field(0, FIELD_VON_MISES_AVG).map_or(0.0, |f| f.max_val)
    }

    /// Lowest nodal-averaged von Mises stress over the surface (frame 0 `von_mises_avg`), else `0.0`.
    #[must_use]
    pub fn min_von_mises_pa(&self) -> f32 {
        self.field(0, FIELD_VON_MISES_AVG).map_or(0.0, |f| f.min_val)
    }

    /// Peak displacement magnitude in frame 0, else `0.0`.
    #[must_use]
    pub fn max_displacement_m(&self) -> f32 {
        self.frame0().map_or(0.0, |f| f.max_displacement_m)
    }

    /// Frame 0 nodal displacements, else empty.
    #[must_use]
    pub fn displacements_m(&self) -> &[[f32; 3]] {
        self.frame0().map_or(&[], |f| f.displacements_m.as_slice())
    }

    /// `true` when some frame carries a [`SurfaceFrame::value`] or a
    /// [`SurfaceFrame::sample_index`], so [`Self::to_bytes`] writes `FXSF` v3.
    pub fn has_frame_values(&self) -> bool {
        self.frames.iter().any(|f| f.value.is_some() || f.sample_index.is_some())
    }

    /// Serialize to a deterministic little-endian binary blob: `FXSF` v3 when some frame carries
    /// a value or a sample index ([`Self::has_frame_values`]), otherwise `FXSF` v2 (unchanged).
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let nv = self.positions_m.len();
        let nt = self.tri_indices.len();
        let nv32 = count_u32("vertex", nv, MAX_SURFACE_VERTICES)?;
        let nt32 = count_u32("triangle", nt, MAX_SURFACE_TRIANGLES)?;
        let ne32 = count_u32("edge", self.element_edges.len(), MAX_SURFACE_EDGES)?;
        let nf32 = count_u32("face name", self.face_names.len(), MAX_SURFACE_FACES)?;
        let nframes32 = count_u32("frame", self.frames.len(), MAX_SURFACE_FRAMES)?;
        if self.tri_face.len() != nt {
            return Err(format!("surface field has {} triangle face tags for {nt} triangles", self.tri_face.len()));
        }
        if self.tri_indices.iter().flatten().any(|&i| i >= nv32) {
            return Err("surface field triangle index out of bounds".into());
        }
        if nf32 > 0 && self.tri_face.iter().any(|&f| f >= nf32) {
            return Err("surface field triangle face index out of bounds".into());
        }
        if self.element_edges.iter().flatten().any(|&i| i >= nv32) {
            return Err("surface field edge index out of bounds".into());
        }

        let mut out = Vec::with_capacity(SURFACE_HEADER_BYTES + nv * 12 + nt * 16 + self.element_edges.len() * 8);
        let v3 = self.has_frame_values();
        out.extend_from_slice(&SURFACE_FIELD_MAGIC);
        put_u32(&mut out, if v3 { SURFACE_FIELD_VERSION } else { SURFACE_FIELD_VERSION_V2 });
        for n in [nv32, nt32, ne32, nf32, nframes32] {
            put_u32(&mut out, n);
        }
        for p in &self.positions_m {
            p.iter().for_each(|&c| put_f32(&mut out, c));
        }
        for t in &self.tri_indices {
            t.iter().for_each(|&i| put_u32(&mut out, i));
        }
        for &f in &self.tri_face {
            put_u32(&mut out, f);
        }
        for e in &self.element_edges {
            e.iter().for_each(|&i| put_u32(&mut out, i));
        }
        for name in &self.face_names {
            put_str(&mut out, "face name", name)?;
        }
        for frame in &self.frames {
            put_str(&mut out, "frame label", &frame.label)?;
            if v3 {
                // The flags, then the value (0.0 when absent) and the sample index (0 when absent).
                let mut flags = 0u8;
                if let Some(v) = frame.value {
                    if !v.is_finite() {
                        return Err(format!("surface frame '{}' has a non-finite value {v}", frame.label));
                    }
                    flags |= FRAME_HAS_VALUE;
                }
                if frame.sample_index.is_some() {
                    flags |= FRAME_HAS_SAMPLE_INDEX;
                }
                out.push(flags);
                put_f64(&mut out, frame.value.unwrap_or(0.0));
                put_u32(&mut out, frame.sample_index.unwrap_or(0));
            }
            put_f32(&mut out, frame.max_displacement_m);
            if frame.displacements_m.len() != nv {
                return Err(format!("surface frame '{}' has {} displacements for {nv} vertices", frame.label, frame.displacements_m.len()));
            }
            for u in &frame.displacements_m {
                u.iter().for_each(|&c| put_f32(&mut out, c));
            }
            put_u32(&mut out, count_u32("field", frame.fields.len(), MAX_SURFACE_FIELDS)?);
            for field in &frame.fields {
                put_str(&mut out, "field name", &field.name)?;
                put_str(&mut out, "field unit", &field.unit)?;
                out.push(field.location as u8);
                put_f32(&mut out, field.min_val);
                put_f32(&mut out, field.max_val);
                let expected = field.location.value_count(nv, nt).ok_or("surface field value count overflow")?;
                if field.values.len() != expected {
                    return Err(format!(
                        "surface field '{}' has {} values, expected {expected} for {:?}",
                        field.name,
                        field.values.len(),
                        field.location
                    ));
                }
                put_u32(&mut out, count_u32("field value", expected, usize::MAX)?);
                field.values.iter().for_each(|&v| put_f32(&mut out, v));
            }
        }
        Ok(out)
    }

    /// Deserialize and validate a little-endian `FXSF` v2 or v3 binary blob. A v3 frame's flags
    /// byte may set only the value and sample-index bits, a present value must be finite, and an
    /// absent value or index must be stored as zero, so a v3 blob with at least one value or index
    /// re-encodes to the same bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < SURFACE_HEADER_BYTES {
            return Err("surface field too short".into());
        }
        let mut r = Reader { bytes, off: 0 };
        if r.take(4, "magic")? != SURFACE_FIELD_MAGIC.as_slice() {
            return Err("invalid surface field magic".into());
        }
        let version = r.u32("version")?;
        if version != SURFACE_FIELD_VERSION && version != SURFACE_FIELD_VERSION_V2 {
            return Err(format!(
                "unsupported surface field version {version} (expected {SURFACE_FIELD_VERSION}, or {SURFACE_FIELD_VERSION_V2} without frame values)"
            ));
        }
        let v3 = version == SURFACE_FIELD_VERSION;
        let nv = r.count("vertex count", MAX_SURFACE_VERTICES)?;
        let nt = r.count("triangle count", MAX_SURFACE_TRIANGLES)?;
        let ne = r.count("edge count", MAX_SURFACE_EDGES)?;
        let nf = r.count("face name count", MAX_SURFACE_FACES)?;
        let nframes = r.count("frame count", MAX_SURFACE_FRAMES)?;

        let positions_m = r.vec3s(nv, "positions")?;

        r.ensure(nt, 12, "triangles")?;
        let mut tri_indices = Vec::with_capacity(nt);
        for _ in 0..nt {
            let t = [r.u32("triangle")?, r.u32("triangle")?, r.u32("triangle")?];
            if t.iter().any(|&i| i as usize >= nv) {
                return Err("surface field triangle index out of bounds".into());
            }
            tri_indices.push(t);
        }

        r.ensure(nt, 4, "triangle faces")?;
        let mut tri_face = Vec::with_capacity(nt);
        for _ in 0..nt {
            let f = r.u32("triangle face")?;
            if nf > 0 && f as usize >= nf {
                return Err("surface field triangle face index out of bounds".into());
            }
            tri_face.push(f);
        }

        r.ensure(ne, 8, "edges")?;
        let mut element_edges = Vec::with_capacity(ne);
        for _ in 0..ne {
            let e = [r.u32("edge")?, r.u32("edge")?];
            if e.iter().any(|&i| i as usize >= nv) {
                return Err("surface field edge index out of bounds".into());
            }
            element_edges.push(e);
        }

        // Each name costs at least its 4-byte length prefix.
        r.ensure(nf, 4, "face names")?;
        let mut face_names = Vec::with_capacity(nf);
        for _ in 0..nf {
            face_names.push(r.string("face name")?);
        }

        r.ensure(nframes, 12, "frames")?;
        let mut frames = Vec::with_capacity(nframes);
        for _ in 0..nframes {
            let label = r.string("frame label")?;
            let (value, sample_index) = if v3 { frame_values(&mut r, &label)? } else { (None, None) };
            let max_displacement_m = r.f32("frame max displacement")?;
            let displacements_m = r.vec3s(nv, "frame displacements")?;
            let nfields = r.count("field count", MAX_SURFACE_FIELDS)?;
            let mut fields = Vec::with_capacity(nfields);
            for _ in 0..nfields {
                let name = r.string("field name")?;
                let unit = r.string("field unit")?;
                let loc_byte = r.u8("field location")?;
                let location =
                    FieldLocation::from_u8(loc_byte).ok_or_else(|| format!("surface field '{name}' has invalid location byte {loc_byte}"))?;
                let min_val = r.f32("field min")?;
                let max_val = r.f32("field max")?;
                let nvals = r.u32("field value count")? as usize;
                let expected = location.value_count(nv, nt).ok_or("surface field value count overflow")?;
                if nvals != expected {
                    return Err(format!("surface field '{name}' has {nvals} values, expected {expected} for {location:?}"));
                }
                let values = r.f32s(nvals, "field values")?;
                fields.push(NamedScalarField { name, unit, location, min_val, max_val, values });
            }
            frames.push(SurfaceFrame { label, displacements_m, max_displacement_m, fields, value, sample_index });
        }

        if r.remaining() != 0 {
            return Err(format!("surface field has {} unread trailing bytes", r.remaining()));
        }
        Ok(Self { positions_m, tri_indices, tri_face, face_names, element_edges, frames })
    }
}

/// Magic bytes of the volume result field (`volume_field.bin`).
/// Reads an `FXSF` v3 frame's flags byte, value and sample index (see
/// [`WireSurfaceField::from_bytes`] for what is refused).
fn frame_values(r: &mut Reader<'_>, label: &str) -> Result<(Option<f64>, Option<u32>), String> {
    let flags = r.u8("frame flags")?;
    if flags & !(FRAME_HAS_VALUE | FRAME_HAS_SAMPLE_INDEX) != 0 {
        return Err(format!("surface frame '{label}' has unknown flags {flags:#04x}"));
    }
    let value = r.f64("frame value")?;
    let index = r.u32("frame sample index")?;
    let value = if flags & FRAME_HAS_VALUE != 0 {
        if !value.is_finite() {
            return Err(format!("surface frame '{label}' has a non-finite value"));
        }
        Some(value)
    } else if value.to_bits() != 0 {
        return Err(format!("surface frame '{label}' stores a value its flags mark absent"));
    } else {
        None
    };
    let index = if flags & FRAME_HAS_SAMPLE_INDEX != 0 {
        Some(index)
    } else if index != 0 {
        return Err(format!("surface frame '{label}' stores a sample index its flags mark absent"));
    } else {
        None
    };
    Ok((value, index))
}

pub const VOLUME_FIELD_MAGIC: [u8; 4] = *b"FXVF";
/// Binary layout version of [`WireVolumeField`].
pub const VOLUME_FIELD_VERSION: u32 = 1;
/// Most volume mesh nodes a [`WireVolumeField`] may carry.
pub const MAX_VOLUME_NODES: usize = 500_000;
/// Most tetrahedra a [`WireVolumeField`] may carry.
pub const MAX_VOLUME_TETS: usize = 2_000_000;

/// `FXVF` header: magic, version, node count, tetrahedron count, field count.
const VOLUME_HEADER_BYTES: usize = 20;

/// One nodal scalar over the volume mesh (SI units, as the surface field's of the same name).
#[derive(Debug, Clone, PartialEq)]
pub struct WireVolumeScalar {
    pub name: String,
    /// One value per volume node (`values.len() == positions_m.len()`).
    pub values: Vec<f32>,
}

/// The solved volume mesh as linear tetrahedra (the Tet10 corner nodes) with nodal results, in
/// SI units (`volume_field.bin`, `FXVF` v1, Phase 5C): what a filled section cut colours.
///
/// Layout (little-endian): `"FXVF"`, `u32` version, `u32` node count `nn`, `u32` tetrahedron
/// count `nt`, `u32` field count `nf`; then `nn × [f32; 3]` positions, `nn × [f32; 3]`
/// displacements, `nt × [u32; 4]` corners; then per field a `u32`-length-prefixed UTF-8 name, a
/// `u32` value count (`== nn`) and `nn × f32` values. Nothing may follow.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WireVolumeField {
    /// Undeformed node positions (m).
    pub positions_m: Vec<[f32; 3]>,
    /// Nodal displacements (m), one per node.
    pub displacements_m: Vec<[f32; 3]>,
    /// The four corner nodes of every tetrahedron.
    pub tet_corners: Vec<[u32; 4]>,
    pub fields: Vec<WireVolumeScalar>,
}

/// A shared reader message (`surface field …`) reworded for the volume field.
fn volume_err(e: String) -> String {
    e.replacen("surface field", "volume field", 1)
}

fn volume_count(what: &str, n: usize, max: usize) -> Result<u32, String> {
    count_u32(what, n, max).map_err(volume_err)
}

impl WireVolumeField {
    /// The nodal scalar called `name`, when present.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&WireVolumeScalar> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Serialize to a deterministic little-endian `FXVF` v1 blob, refusing an inconsistent field.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let nn = self.positions_m.len();
        let nn32 = volume_count("node", nn, MAX_VOLUME_NODES)?;
        let nt32 = volume_count("tetrahedron", self.tet_corners.len(), MAX_VOLUME_TETS)?;
        let nf32 = volume_count("field", self.fields.len(), MAX_SURFACE_FIELDS)?;
        if self.displacements_m.len() != nn {
            return Err(format!("volume field has {} displacements for {nn} nodes", self.displacements_m.len()));
        }
        if self.tet_corners.iter().flatten().any(|&i| i >= nn32) {
            return Err("volume field tetrahedron index out of bounds".into());
        }
        let mut out = Vec::with_capacity(VOLUME_HEADER_BYTES + nn * 24 + self.tet_corners.len() * 16 + self.fields.len() * (nn * 4 + 32));
        out.extend_from_slice(&VOLUME_FIELD_MAGIC);
        put_u32(&mut out, VOLUME_FIELD_VERSION);
        for n in [nn32, nt32, nf32] {
            put_u32(&mut out, n);
        }
        for p in self.positions_m.iter().chain(&self.displacements_m) {
            p.iter().for_each(|&c| put_f32(&mut out, c));
        }
        for t in &self.tet_corners {
            t.iter().for_each(|&i| put_u32(&mut out, i));
        }
        for field in &self.fields {
            put_str(&mut out, "field name", &field.name).map_err(volume_err)?;
            if field.values.len() != nn {
                return Err(format!("volume field '{}' has {} values for {nn} nodes", field.name, field.values.len()));
            }
            field.values.iter().for_each(|&v| put_f32(&mut out, v));
        }
        Ok(out)
    }

    /// Deserialize and validate an untrusted little-endian `FXVF` v1 blob: every count is capped,
    /// every corner index is checked and no byte may be left over.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        Self::decode(bytes).map_err(volume_err)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < VOLUME_HEADER_BYTES {
            return Err("volume field too short".into());
        }
        let mut r = Reader { bytes, off: 0 };
        if r.take(4, "magic")? != VOLUME_FIELD_MAGIC.as_slice() {
            return Err("volume field has invalid FXVF magic".into());
        }
        let version = r.u32("version")?;
        if version != VOLUME_FIELD_VERSION {
            return Err(format!("volume field version {version} is unsupported (expected {VOLUME_FIELD_VERSION})"));
        }
        let nn = r.count("node count", MAX_VOLUME_NODES)?;
        let nt = r.count("tetrahedron count", MAX_VOLUME_TETS)?;
        let nf = r.count("field count", MAX_SURFACE_FIELDS)?;
        let positions_m = r.vec3s(nn, "positions")?;
        let displacements_m = r.vec3s(nn, "displacements")?;
        r.ensure(nt, 16, "tetrahedra")?;
        let mut tet_corners = Vec::with_capacity(nt);
        for _ in 0..nt {
            let t = [r.u32("tetrahedron")?, r.u32("tetrahedron")?, r.u32("tetrahedron")?, r.u32("tetrahedron")?];
            if t.iter().any(|&i| i as usize >= nn) {
                return Err("volume field tetrahedron index out of bounds".into());
            }
            tet_corners.push(t);
        }
        // Each field costs at least its 4-byte name length prefix.
        r.ensure(nf, 4, "fields")?;
        let mut fields = Vec::with_capacity(nf);
        for _ in 0..nf {
            let name = r.string("field name")?;
            let values = r.f32s(nn, "field values")?;
            fields.push(WireVolumeScalar { name, values });
        }
        if r.remaining() != 0 {
            return Err(format!("volume field has {} unread trailing bytes", r.remaining()));
        }
        Ok(Self { positions_m, displacements_m, tet_corners, fields })
    }
}

/// 4-stage chained staleness keys: `geometry -> mesh -> stiffness -> solve`.
///
/// - `geometry_hash`: content hash of body triangulation + persistent face names + analytic surfaces only.
/// - `mesh_hash`: `H(geometry_hash, mesh settings, solid mesh volume references)`.
/// - `stiffness_hash`: `H(mesh_hash, material, constraints)`.
/// - `solve_hash`: `H(stiffness_hash, protocol_version, solver_fingerprint, loads)`, plus the
///   analysis type for non-static studies (static keys are unchanged from Phase 2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StalenessKeys {
    pub geometry_hash: String,
    pub mesh_hash: String,
    pub stiffness_hash: String,
    pub solve_hash: String,
}

/// Compact study definition persisted inside `document.metadata["com.jtn0123.fea"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FeaStudy {
    pub id: String,
    pub name: String,
    pub body: String,
    pub material: WireMaterial,
    #[serde(default)]
    pub mesh: WireMeshSettings,
    #[serde(default)]
    pub constraints: Vec<WireConstraint>,
    #[serde(default)]
    pub loads: Vec<WireLoad>,
    #[serde(default)]
    pub limits: WireLimits,
    /// Solve with the material assigned to the CAD body (falling back to `material` when the
    /// body has none with elastic data).
    #[serde(default)]
    pub use_cad_material: bool,
    /// Analysis kind (Phase 3A). Static studies omit the key, so saved Phase 2 designs are unchanged.
    #[serde(default, skip_serializing_if = "WireAnalysisType::is_static")]
    pub analysis: WireAnalysisType,
    /// Phase 3C multi-body assembly: the participating bodies, by stable key. When empty, the
    /// legacy single-body [`FeaStudy::body`] applies (saved single-body designs are unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<FeaStudyBody>,
    /// Bonded ties between faces of different bodies; each [`WireFaceRef::body`] indexes
    /// [`FeaStudy::bodies`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ties: Vec<WireTie>,
    /// Unilateral contact pairs between faces of different bodies (Phase 4A, nonlinear static
    /// only); each [`WireFaceRef::body`] indexes [`FeaStudy::bodies`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<WireContact>,
    /// High-cycle fatigue (S–N) evaluation of the stress result (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatigue: Option<WireFatigueConfig>,
    /// Set of effective materials for which the fatigue curve was entered or confirmed.
    /// App metadata only. Never trust an unconfirmed curve after an alloy change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatigue_materials: Option<String>,
    /// Thin-wall shell idealization of the single body (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<WireShellSection>,
}

impl FeaStudy {
    /// One fatigue curve serves every body. Keep its binding across a reorder or a
    /// second instance of the same material. Use the name and mechanical data, so a
    /// renamed alloy or a same-name material with different properties needs review.
    #[must_use]
    pub fn fatigue_material_key<'a>(materials: impl IntoIterator<Item = &'a WireMaterial>) -> String {
        let identities: std::collections::BTreeSet<_> = materials
            .into_iter()
            .map(|m| (m.name.trim().to_lowercase(), m.young_pa.to_bits(), m.poisson.to_bits(), m.yield_pa.map(f64::to_bits)))
            .collect();
        hash_stage("fatigue-materials", "", &identities)
    }

    /// Whether this is a Phase 3C multi-body study (else the single body [`FeaStudy::body`]).
    #[must_use]
    pub fn is_multibody(&self) -> bool {
        !self.bodies.is_empty()
    }
}

/// Stable body key surviving assembly instance reordering, component renaming, and first-instance deletion.
/// Derived from `Document::body_frames_with_source`: `definition` is the source body name in its
/// component and `occurrence_path` is the chain of stable `Occurrence.id` values (`[]` for root bodies).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FeaBodyKey {
    pub definition: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub occurrence_path: Vec<u64>,
}

/// One body taking part in a multi-body study, with its own material and mesh choices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FeaStudyBody {
    pub key: FeaBodyKey,
    /// The body's world name when it was added (display only; never used to resolve it).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Solve with the material assigned to the CAD body (falling back to `material`, then to the
    /// study's own material). Persisted explicitly as a boolean; command inputs distinguish an
    /// omitted field from an explicit `false` via [`Self::resolve_use_cad_material`].
    #[serde(default)]
    pub use_cad_material: bool,
    /// This body's material override (`None`: the study's material).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<WireMaterial>,
    /// This body's mesh settings (`None`: the study's mesh).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<WireMeshSettings>,
    /// Thin-wall shell idealization of this body (Phase 5C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<WireShellSection>,
}

impl FeaStudyBody {
    /// Resolve whether a body entry follows its CAD material when `use_cad_material` may be
    /// omitted from command input:
    /// - an explicit `Some(flag)` is always honoured;
    /// - when omitted and the entry gives its own `material` override, defaults to `false`
    ///   (matching study-level creation, where an explicit material wins over CAD material);
    /// - otherwise inherits `inherited_use_cad_material` (the study's policy for new entries, or
    ///   the existing entry's setting on an update that preserves it).
    #[must_use]
    pub const fn resolve_use_cad_material(explicit: Option<bool>, has_material_override: bool, inherited_use_cad_material: bool) -> bool {
        match explicit {
            Some(flag) => flag,
            None if has_material_override => false,
            None => inherited_use_cad_material,
        }
    }
}

/// Top-level payload stored under `document.metadata["com.jtn0123.fea"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FeaDocumentData {
    #[serde(default = "default_study_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub studies: Vec<FeaStudy>,
}

impl Default for FeaDocumentData {
    fn default() -> Self {
        Self { version: STUDY_SCHEMA_VERSION, studies: Vec::new() }
    }
}

impl FeaDocumentData {
    /// Verify that the stored study metadata's schema version is supported by this build.
    ///
    /// Rejects `version == 0` (invalid) and any `version > STUDY_SCHEMA_VERSION` (written by a
    /// newer SolidCraft build) so older builds refuse cleanly rather than silently losing or
    /// overwriting newer study fields.
    ///
    /// # Errors
    /// Returns a user-facing message naming the file's schema version and the supported
    /// [`STUDY_SCHEMA_VERSION`] when the version is unsupported.
    pub fn validate_version(&self) -> Result<(), String> {
        if self.version == 0 {
            return Err(format!(
                "saved simulation studies have invalid schema version 0 (this version of SolidCraft supports version {STUDY_SCHEMA_VERSION}); update SolidCraft or repair the file before editing or solving"
            ));
        }
        if self.version > STUDY_SCHEMA_VERSION {
            return Err(format!(
                "saved simulation studies use schema version {}, but this version of SolidCraft only supports up to version {STUDY_SCHEMA_VERSION}; update SolidCraft before editing or solving",
                self.version
            ));
        }
        Ok(())
    }
}

fn default_study_schema_version() -> u32 {
    STUDY_SCHEMA_VERSION
}

/// Compute the 4-stage staleness chain (`geometry -> mesh -> stiffness -> solve`) given a
/// precomputed `geometry_hash`, the study definition, and the worker/solver cache fingerprint.
#[must_use]
pub fn compute_staleness_keys(geometry_hash: &str, study: &FeaStudy, solver_fingerprint: &str) -> StalenessKeys {
    compute_staleness_keys_with_material(geometry_hash, study, &study.material, solver_fingerprint)
}

/// [`compute_staleness_keys`] with the material actually solved with (`effective_material`):
/// the CAD body's assigned material when [`FeaStudy::use_cad_material`] is set, so reassigning it
/// re-solves. With `effective_material == &study.material` the keys equal [`compute_staleness_keys`].
#[must_use]
pub fn compute_staleness_keys_with_material(
    geometry_hash: &str,
    study: &FeaStudy,
    effective_material: &WireMaterial,
    solver_fingerprint: &str,
) -> StalenessKeys {
    single_body_staleness(geometry_hash, study, effective_material, &[], solver_fingerprint)
}

fn single_body_staleness(
    geometry_hash: &str,
    study: &FeaStudy,
    effective_material: &WireMaterial,
    cad_volumes_m3: &[Option<f64>],
    solver_fingerprint: &str,
) -> StalenessKeys {
    let mesh_hash = match &study.shell {
        None if !cad_volumes_m3.is_empty() => hash_stage("mesh-volume-v1", geometry_hash, &(&study.mesh, cad_volumes_m3)),
        None => hash_stage("mesh", geometry_hash, &study.mesh),
        Some(shell) => hash_stage("mesh", geometry_hash, &(&study.mesh, shell)),
    };
    let stiffness_hash = hash_stage("stiffness", &mesh_hash, &(effective_material, &study.constraints));
    let solve_hash = solve_stage_hash(&stiffness_hash, study, solver_fingerprint);
    StalenessKeys { geometry_hash: geometry_hash.to_owned(), mesh_hash, stiffness_hash, solve_hash }
}

/// The 4-stage staleness chain of a study given each participating body's geometry hash and
/// solved-with material (in [`FeaStudy::bodies`] order). A single-body study (no
/// [`FeaStudy::bodies`]) keys exactly as [`compute_staleness_keys_with_material`] on its first
/// entry. A multi-body study hashes every body's key and geometry, its mesh override, its
/// effective material, and the study's ties, so changing any of them re-solves. For a prepared CAD
/// study use [`compute_multibody_staleness_keys_with_volumes`] to include the mesh qualification inputs.
#[must_use]
pub fn compute_multibody_staleness_keys(
    body_geometry_hashes: &[String],
    effective_materials: &[WireMaterial],
    study: &FeaStudy,
    solver_fingerprint: &str,
) -> StalenessKeys {
    compute_multibody_staleness_keys_with_volumes(body_geometry_hashes, effective_materials, &[], study, solver_fingerprint)
}

/// Keys for a prepared CAD study. Send one volume per body, in study order, including `None` wherever
/// the worker must qualify against boundary facets. Even an all-absent list must differ from a cache
/// made before references were recorded. Only the solid mesher uses these volumes.
#[must_use]
pub fn compute_multibody_staleness_keys_with_volumes(
    body_geometry_hashes: &[String],
    effective_materials: &[WireMaterial],
    cad_volumes_m3: &[Option<f64>],
    study: &FeaStudy,
    solver_fingerprint: &str,
) -> StalenessKeys {
    let cad_volumes_m3 = if study.analysis.is_cfd() { &[] } else { cad_volumes_m3 };
    if !study.is_multibody() {
        let geometry = body_geometry_hashes.first().map_or("", String::as_str);
        let material = effective_materials.first().unwrap_or(&study.material);
        return single_body_staleness(geometry, study, material, cad_volumes_m3, solver_fingerprint);
    }
    let keyed: Vec<(&FeaBodyKey, Option<&String>)> = study.bodies.iter().enumerate().map(|(i, b)| (&b.key, body_geometry_hashes.get(i))).collect();
    let geometry_hash = hash_stage("geometry-multi", "", &keyed);
    let body_meshes: Vec<Option<&WireMeshSettings>> = study.bodies.iter().map(|b| b.mesh.as_ref()).collect();
    let body_shells: Vec<Option<&WireShellSection>> = study.bodies.iter().map(|b| b.shell.as_ref()).collect();
    let mesh_hash = if study.shell.is_some() || body_shells.iter().any(Option::is_some) {
        hash_stage("mesh-multi", &geometry_hash, &(&study.mesh, &body_meshes, &study.shell, &body_shells))
    } else if cad_volumes_m3.is_empty() {
        hash_stage("mesh-multi", &geometry_hash, &(&study.mesh, &body_meshes))
    } else {
        hash_stage("mesh-multi-volume-v1", &geometry_hash, &(&study.mesh, &body_meshes, cad_volumes_m3))
    };
    let stiffness_hash = hash_stage("stiffness-multi", &mesh_hash, &(effective_materials, &study.constraints, &study.ties));
    let solve_hash = solve_stage_hash(&stiffness_hash, study, solver_fingerprint);
    StalenessKeys { geometry_hash, mesh_hash, stiffness_hash, solve_hash }
}

/// The `solve` stage: loads (and the analysis kind for non-static studies). The analysis is
/// hashed through its JSON form, whose Phase 5B fields (`arc_length`, `preload_loads`) are left
/// out when unset, so Phase 4A nonlinear keys are unchanged; drop tests, random vibration and
/// CFD flow (Phase 5A) change only this stage. Contact pairs join the payload only when present, so studies without
/// contacts keep their Phase 3 keys; a fatigue evaluation joins it only when present too (it
/// changes the solve, never the mesh or stiffness).
fn solve_stage_hash(stiffness_hash: &str, study: &FeaStudy, solver_fingerprint: &str) -> String {
    // What runs is hashed: a drop test without a velocity mode keys as the mode it resolves to,
    // so storing the resolved mode later does not make its results stale.
    let analysis = study.analysis.with_resolved_drop_velocity_mode();
    if let Some(fatigue) = &study.fatigue {
        // A material confirmation changes which fatigue verdicts may be used, even
        // after an undo. Do not pick up a previous approval or convergence report.
        if let Some(key) = &study.fatigue_materials {
            return hash_stage(
                "solve",
                stiffness_hash,
                &(PROTOCOL_VERSION, solver_fingerprint, &study.loads, &analysis, &study.contacts, fatigue, key),
            );
        }
        return hash_stage("solve", stiffness_hash, &(PROTOCOL_VERSION, solver_fingerprint, &study.loads, &analysis, &study.contacts, fatigue));
    }
    if analysis.is_static() && study.contacts.is_empty() {
        hash_stage("solve", stiffness_hash, &(PROTOCOL_VERSION, solver_fingerprint, &study.loads))
    } else if study.contacts.is_empty() {
        hash_stage("solve", stiffness_hash, &(PROTOCOL_VERSION, solver_fingerprint, &study.loads, &analysis))
    } else {
        hash_stage("solve", stiffness_hash, &(PROTOCOL_VERSION, solver_fingerprint, &study.loads, &analysis, &study.contacts))
    }
}

fn hash_stage<T: Serialize>(tag: &str, parent_hash: &str, payload: &T) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tag.as_bytes());
    hasher.update([0u8]);
    hasher.update(parent_hash.as_bytes());
    hasher.update([0u8]);
    if let Ok(bytes) = serde_json::to_vec(payload) {
        hasher.update(bytes);
    }
    hex_encode(&hasher.finalize())
}

/// Lowercase hex encoding without extra dependencies.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Fewest values a parametric sweep (`sim.sweep`) evaluates.
pub const MIN_SWEEP_POINTS: usize = 2;
/// Most values a parametric sweep (`sim.sweep`) evaluates.
pub const MAX_SWEEP_POINTS: usize = 25;
const _: () = assert!(MIN_SWEEP_POINTS < MAX_SWEEP_POINTS);

/// One evaluated design point of a parametric FEA sweep (`sim.sweep`).
///
/// A point that could not be rebuilt, meshed or solved carries `error` and no metrics; the
/// other points of the sweep still run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SweepPoint {
    /// The swept parameter's value, in the parameter's own unit.
    pub value: f64,
    /// The expression the parameter was given for this point (e.g. `12.5 mm`).
    pub expression: String,
    /// Mass of every analysed body (CAD volume × density), when every density is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass_kg: Option<f64>,
    /// Modeled solver/shell mass in kg, distinct from CAD solid [`Self::mass_kg`] when the
    /// structural model uses a different mass than the solid body (e.g. thin-wall shell thickness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modeled_mass_kg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_displacement_m: Option<f64>,
    /// A displacement-based decision needs an explicit clean result, including when applying a stored point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement_requires_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_von_mises_pa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_safety_factor: Option<f64>,
    /// Interpretation of the safety factor for this point, when assessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_assessment: Option<SafetyAssessment>,
    /// First non-rigid natural frequency (modal studies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_freq_hz: Option<f64>,
    /// A frequency-based decision needs an explicitly checked, reliable mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_requires_review: Option<bool>,
    /// Lowest positive buckling load factor (linear buckling studies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_blf: Option<f64>,
    /// Highest temperature: a steady thermal study's, an airflow study's solid's, or a transient
    /// thermal study's over all saved times (absent when an older worker did not report it; the
    /// end time's is [`Self::final_temperature_c`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_temperature_c: Option<f64>,
    /// A transient thermal study's highest temperature at the end time (a cooling part's is below
    /// its [`Self::max_temperature_c`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_temperature_c: Option<f64>,
    /// The solve hash of this point's result (its sidecar cache key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solve_hash: Option<String>,
    /// Why this point has no result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Material-assumption and solver reliability warnings for this point (e.g. fallback steel,
    /// inferred face bindings, unsettled airflow).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when this point's metrics rely on provisional assumptions (fallback material,
    /// inferred faces, unsettled airflow) rather than a fully verified setup.
    #[serde(default)]
    pub provisional_feasibility: bool,
}

impl SweepPoint {
    /// A point with no result yet.
    #[must_use]
    pub fn new(value: f64, expression: impl Into<String>) -> Self {
        Self {
            value,
            expression: expression.into(),
            mass_kg: None,
            modeled_mass_kg: None,
            max_displacement_m: None,
            displacement_requires_review: None,
            max_von_mises_pa: None,
            min_safety_factor: None,
            safety_assessment: None,
            first_freq_hz: None,
            frequency_requires_review: None,
            critical_blf: None,
            max_temperature_c: None,
            final_temperature_c: None,
            solve_hash: None,
            error: None,
            warnings: Vec::new(),
            provisional_feasibility: false,
        }
    }

    /// A point that failed with `error`.
    #[must_use]
    pub fn failed(value: f64, expression: impl Into<String>, error: impl Into<String>) -> Self {
        Self { error: Some(error.into()), ..Self::new(value, expression) }
    }
}

/// Complete report returned by `sim.sweep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SweepReport {
    pub study_id: String,
    /// The swept user parameter's name.
    pub parameter: String,
    /// The parameter's unit (empty for a unitless parameter).
    pub unit: String,
    /// The parameter's expression before the sweep; the design keeps it.
    pub original_expression: String,
    /// One point per swept value, in sweep order.
    pub points: Vec<SweepPoint>,
    /// Study-level and aggregated point warnings (fallback steel, inferred faces, unsettled
    /// airflow, or shell/solid mass mismatch).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when any evaluated point rests on provisional assumptions rather than verified
    /// material/solver inputs.
    #[serde(default)]
    pub provisional_feasibility: bool,
}

/// Most user parameters a design optimization (`sim.optimize`) may drive at once.
pub const MAX_OPTIMIZE_VARS: usize = 4;
/// Most design evaluations (rebuild + solve) one optimization may run.
pub const MAX_OPTIMIZE_EVALS: usize = 60;
/// Design evaluations an optimization runs when the request names no budget.
pub const DEFAULT_OPTIMIZE_EVALS: usize = 24;

/// One user parameter a design optimization drives, within `[min, max]` in the parameter's unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizeVariable {
    /// Name of a numeric user parameter.
    pub name: String,
    /// Smallest value the optimizer may try, in the parameter's own unit.
    pub min: f64,
    /// Largest value the optimizer may try (greater than `min`).
    pub max: f64,
    /// Where the search starts (default: the parameter's current value when inside the bounds,
    /// else the middle of the bounds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
}

/// What a design optimization minimizes (or maximizes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptimizeObjective {
    /// Lightest design (CAD volume × density of every analysed body).
    #[default]
    MinimizeMass,
    /// Smallest peak displacement.
    MinimizeDisplacement,
    /// Smallest peak von Mises stress.
    MinimizeStress,
    /// Highest first non-rigid natural frequency (modal studies).
    MaximizeFirstFrequency,
}

impl OptimizeObjective {
    /// Every objective, in menu order.
    pub const ALL: [Self; 4] = [Self::MinimizeMass, Self::MinimizeDisplacement, Self::MinimizeStress, Self::MaximizeFirstFrequency];

    /// `true` when larger values of the objective are better.
    #[must_use]
    pub fn maximizes(self) -> bool {
        matches!(self, Self::MaximizeFirstFrequency)
    }

    /// The raw objective metric of `point` (kg, m, Pa or Hz), if the point has it.
    #[must_use]
    pub fn metric(self, point: &OptimizePoint) -> Option<f64> {
        let value = match self {
            Self::MinimizeMass => point.mass_kg,
            Self::MinimizeDisplacement => point.max_displacement_m,
            Self::MinimizeStress => point.max_von_mises_pa,
            Self::MaximizeFirstFrequency => point.first_freq_hz,
        };
        value.filter(|v| v.is_finite())
    }
}

/// Optional design limits a design optimization must respect; a design breaking any of them is
/// infeasible and always ranks below every feasible design.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizeConstraints {
    /// Lowest acceptable minimum safety factor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_safety_factor: Option<f64>,
    /// Largest acceptable peak displacement (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_displacement_m: Option<f64>,
    /// Largest acceptable peak von Mises stress (Pa).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_von_mises_pa: Option<f64>,
    /// Lowest acceptable first natural frequency (Hz).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_first_freq_hz: Option<f64>,
}

impl OptimizeConstraints {
    /// `true` when no limit is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.min_safety_factor.is_none() && self.max_displacement_m.is_none() && self.max_von_mises_pa.is_none() && self.min_first_freq_hz.is_none()
    }
}

/// One evaluated design of a design optimization (`sim.optimize`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizePoint {
    /// Evaluation number, from 0.
    pub iteration: u32,
    /// Each variable's value, in variable order and the parameter's own unit.
    pub values: Vec<f64>,
    /// The expression each parameter was given (e.g. `12.5 mm`).
    pub expressions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass_kg: Option<f64>,
    /// Modeled solver/shell mass in kg, distinct from CAD solid [`Self::mass_kg`] when the
    /// structural model uses a different mass than the solid body (e.g. thin-wall shell thickness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modeled_mass_kg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_displacement_m: Option<f64>,
    /// A displacement-based decision needs an explicit clean result, including when applying a stored point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement_requires_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_von_mises_pa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_safety_factor: Option<f64>,
    /// Interpretation of the safety factor for this candidate, when assessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_assessment: Option<SafetyAssessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_freq_hz: Option<f64>,
    /// A frequency-based decision needs an explicitly checked, reliable mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_requires_review: Option<bool>,
    /// The objective metric of this design (kg, m, Pa or Hz).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective_value: Option<f64>,
    /// Every constraint holds.
    pub feasible: bool,
    /// Relative constraint violation (`0` when feasible).
    pub penalty: f64,
    /// Why this design has no result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The design repeated an earlier evaluation and reused its result.
    #[serde(default)]
    pub cached: bool,
    /// Material-assumption and solver reliability warnings for this candidate (e.g. fallback
    /// steel, inferred face bindings, unsettled airflow).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when this candidate's feasibility rests on provisional assumptions (fallback
    /// material, inferred faces, unsettled airflow) rather than a verified pass.
    #[serde(default)]
    pub provisional_feasibility: bool,
}

impl OptimizePoint {
    /// A design with no result yet.
    #[must_use]
    pub fn new(iteration: u32, values: Vec<f64>, expressions: Vec<String>) -> Self {
        Self {
            iteration,
            values,
            expressions,
            mass_kg: None,
            modeled_mass_kg: None,
            max_displacement_m: None,
            displacement_requires_review: None,
            max_von_mises_pa: None,
            min_safety_factor: None,
            safety_assessment: None,
            first_freq_hz: None,
            frequency_requires_review: None,
            objective_value: None,
            feasible: false,
            penalty: 0.0,
            error: None,
            cached: false,
            warnings: Vec::new(),
            provisional_feasibility: false,
        }
    }

    /// A design that failed with `error` (infeasible).
    #[must_use]
    pub fn failed(iteration: u32, values: Vec<f64>, expressions: Vec<String>, error: impl Into<String>) -> Self {
        Self { error: Some(error.into()), ..Self::new(iteration, values, expressions) }
    }
}

/// Complete report returned by `sim.optimize`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizeReport {
    pub study_id: String,
    pub study_name: String,
    /// The driven parameters and their bounds.
    pub variables: Vec<OptimizeVariable>,
    /// Each variable's unit (empty for a unitless parameter).
    pub units: Vec<String>,
    pub objective: OptimizeObjective,
    pub constraints: OptimizeConstraints,
    /// Every evaluated design, in evaluation order (the first is the starting design).
    pub evaluations: Vec<OptimizePoint>,
    /// Index into `evaluations` of the best design (feasible first, then best objective).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_index: Option<usize>,
    /// The search narrowed its step below the tolerance before the evaluation budget ran out.
    pub converged: bool,
    /// Objective of the starting design.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_objective: Option<f64>,
    /// Objective of the best design.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_objective: Option<f64>,
    /// Top-level and winning-candidate warnings carried into the report (fallback steel, inferred
    /// faces, unsettled airflow, or shell/solid mass mismatch).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when the winning candidate's feasibility rests on provisional assumptions rather
    /// than verified material/solver inputs.
    #[serde(default)]
    pub provisional_feasibility: bool,
    /// Number of evaluations that rebuilt and solved with usable metrics (excluding failed trials).
    #[serde(default)]
    pub valid_evaluations: usize,
    /// Why the search stopped (distinguishing convergence from budget exhaustion or zero valid
    /// trial points).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination_reason: Option<String>,
}

impl OptimizeReport {
    /// The best design, if any was evaluated.
    #[must_use]
    pub fn best(&self) -> Option<&OptimizePoint> {
        self.evaluations.get(self.best_index?)
    }
}

#[cfg(test)]
mod sweep_type_tests {
    use super::*;

    #[test]
    fn safety_assessment_roundtrips_with_snake_case_statuses() {
        for (status, tag) in [
            (SafetyStatus::Diagnostic, "diagnostic"),
            (SafetyStatus::NoContact, "no_contact"),
            (SafetyStatus::Unavailable, "unavailable"),
            (SafetyStatus::Converged, "converged"),
            (SafetyStatus::Unresolved, "unresolved"),
            (SafetyStatus::Singular, "singular"),
        ] {
            let assessment = SafetyAssessment { status, reason: "Evidence".into(), diagnostic_safety_factor: None };
            let json = serde_json::to_value(&assessment).unwrap();
            assert_eq!(json["status"], tag);
            assert_eq!(serde_json::from_value::<SafetyAssessment>(json).unwrap(), assessment);
        }
    }

    #[test]
    fn sweep_report_roundtrips_and_omits_empty_metrics() {
        let mut solved = SweepPoint::new(10.0, "10 mm");
        solved.mass_kg = Some(0.785);
        solved.modeled_mass_kg = Some(0.157);
        solved.max_displacement_m = Some(1.5e-5);
        solved.max_von_mises_pa = Some(4.2e7);
        solved.min_safety_factor = Some(5.9);
        solved.safety_assessment = Some(SafetyAssessment {
            status: SafetyStatus::Diagnostic,
            reason: "Assumed structural steel".into(),
            diagnostic_safety_factor: solved.min_safety_factor,
        });
        solved.first_freq_hz = Some(812.5);
        solved.critical_blf = Some(14.0);
        solved.max_temperature_c = Some(85.0);
        solved.solve_hash = Some("abc123".into());
        solved.warnings = vec!["Assumed structural steel".into()];
        solved.provisional_feasibility = true;
        let report = SweepReport {
            study_id: "bar".into(),
            parameter: "width".into(),
            unit: "mm".into(),
            original_expression: "10 mm".into(),
            points: vec![solved, SweepPoint::failed(0.5, "0.5 mm", "rebuild failed")],
            warnings: vec!["Assumed structural steel".into()],
            provisional_feasibility: true,
        };
        let text = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<SweepReport>(&text).unwrap(), report);

        let failed = serde_json::to_value(&report.points[1]).unwrap();
        assert_eq!(failed, serde_json::json!({"value": 0.5, "expression": "0.5 mm", "error": "rebuild failed", "provisional_feasibility": false}));
        let bare: SweepPoint = serde_json::from_str(r#"{"value": 2.0, "expression": "2"}"#).unwrap();
        assert_eq!(bare, SweepPoint::new(2.0, "2"));

        // Older SweepReport JSON without warnings/provisional_feasibility still parses cleanly.
        let legacy_report: SweepReport = serde_json::from_str(
            r#"{"study_id":"bar","parameter":"width","unit":"mm","original_expression":"10 mm","points":[{"value":2.0,"expression":"2"}]}"#,
        )
        .unwrap();
        assert!(legacy_report.warnings.is_empty());
        assert!(!legacy_report.provisional_feasibility);
        assert_eq!(legacy_report.points[0].modeled_mass_kg, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "study-1".into(),
            name: "Axial Bar".into(),
            body: "Body1".into(),
            material: WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: Some(7850.0),
                yield_pa: Some(250e6),
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: WireMeshSettings { target_size_m: Some(0.005), quadratic: true, max_tets: 100_000, ..WireMeshSettings::default() },
            constraints: vec![WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp".into(), face_names: vec!["F1".into()] }],
            loads: vec![WireLoad::ForceOnFaces {
                face_refs: Vec::new(),
                name: "Pull".into(),
                face_names: vec!["F2".into()],
                force_n: [1000.0, 0.0, 0.0],
            }],
            limits: WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::Static,
        }
    }

    fn sample_surface_field() -> WireSurfaceField {
        let positions_m = vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]];
        let tri_indices = vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]];
        let displacements_m = vec![[0.0; 3], [1e-5, 0.0, 0.0], [0.0, 2e-5, 0.0], [0.0, 0.0, -3e-5]];
        let vm = NamedScalarField {
            name: FIELD_VON_MISES_AVG.into(),
            unit: "Pa".into(),
            location: FieldLocation::Node,
            min_val: 1e6,
            max_val: 4e6,
            values: vec![1e6, 2e6, 3e6, 4e6],
        };
        let unavg = NamedScalarField {
            name: FIELD_VON_MISES_UNAVG.into(),
            unit: "Pa".into(),
            location: FieldLocation::TriangleCorner,
            min_val: 0.5e6,
            max_val: 5e6,
            values: (0..12).map(|i| 0.5e6 + i as f32 * 0.4e6).collect(),
        };
        WireSurfaceField {
            positions_m,
            tri_indices,
            tri_face: vec![0, 1, 2, 1],
            face_names: vec!["F1:base".into(), "F1:side".into(), "F1:top".into()],
            element_edges: vec![[0, 1], [1, 2], [2, 0], [0, 3], [1, 3], [2, 3]],
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m,
                max_displacement_m: 3e-5,
                fields: vec![vm, unavg],
                ..SurfaceFrame::default()
            }],
        }
    }

    #[test]
    fn surface_field_v2_roundtrips_exactly() {
        let sf = sample_surface_field();
        let bytes = sf.to_bytes().unwrap();
        assert_eq!(&bytes[0..4], b"FXSF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        let back = WireSurfaceField::from_bytes(&bytes).unwrap();
        assert_eq!(back, sf);
        assert_eq!(back.to_bytes().unwrap(), bytes, "re-encoding must be byte-identical");
        assert_eq!(back.max_von_mises_pa(), 4e6);
        assert_eq!(back.min_von_mises_pa(), 1e6);
        assert_eq!(back.max_displacement_m(), 3e-5);
        assert_eq!(back.displacements_m().len(), 4);
        assert_eq!(back.frame0().map(|f| f.label.as_str()), Some("Static"));
        assert!(back.field(0, FIELD_VON_MISES_UNAVG).is_some());
        assert!(back.field(0, "nope").is_none());
        assert!(back.field(1, FIELD_VON_MISES_AVG).is_none());
        let unavg = back.field(0, FIELD_VON_MISES_UNAVG).unwrap();
        assert_eq!(unavg.corner_values(1, [0, 1, 3]), Some([unavg.values[3], unavg.values[4], unavg.values[5]]));
        let vm = back.field(0, FIELD_VON_MISES_AVG).unwrap();
        assert_eq!(vm.corner_values(1, [0, 1, 3]), Some([1e6, 2e6, 4e6]));
    }

    #[test]
    fn surface_field_without_frames_has_safe_defaults() {
        let mut sf = sample_surface_field();
        sf.frames.clear();
        let back = WireSurfaceField::from_bytes(&sf.to_bytes().unwrap()).unwrap();
        assert_eq!(back.max_von_mises_pa(), 0.0);
        assert_eq!(back.min_von_mises_pa(), 0.0);
        assert_eq!(back.max_displacement_m(), 0.0);
        assert!(back.displacements_m().is_empty());
    }

    #[test]
    fn surface_field_rejects_v1_and_bad_magic() {
        let mut bytes = sample_surface_field().to_bytes().unwrap();
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(WireSurfaceField::from_bytes(&bytes).unwrap_err(), "unsupported surface field version 1 (expected 3, or 2 without frame values)");
        bytes[4..8].copy_from_slice(&4u32.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&bytes).unwrap_err().contains("version 4"));
        let mut bad = sample_surface_field().to_bytes().unwrap();
        bad[0] = b'X';
        assert!(WireSurfaceField::from_bytes(&bad).unwrap_err().contains("magic"));
        assert!(WireSurfaceField::from_bytes(&[0u8; 10]).is_err());
    }

    #[test]
    fn surface_field_rejects_out_of_bounds_and_truncation() {
        let good = sample_surface_field().to_bytes().unwrap();
        // Header layout: magic, version, nv, nt, ne, nf, nframes.
        let positions_end = 28 + 4 * 12;
        // Triangle index out of bounds.
        let mut b = good.clone();
        b[positions_end..positions_end + 4].copy_from_slice(&99u32.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("triangle index"));
        // Triangle face index out of bounds.
        let tri_face_at = positions_end + 4 * 12;
        let mut b = good.clone();
        b[tri_face_at..tri_face_at + 4].copy_from_slice(&7u32.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("face index"));
        // Element edge index out of bounds.
        let edges_at = tri_face_at + 4 * 4;
        let mut b = good.clone();
        b[edges_at + 4..edges_at + 8].copy_from_slice(&4u32.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("edge index"));
        // Trailing bytes and truncation.
        let mut b = good.clone();
        b.push(0);
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("trailing"));
        for cut in [29, positions_end + 3, good.len() - 1] {
            assert!(WireSurfaceField::from_bytes(&good[..cut]).is_err(), "truncated at {cut} must be refused");
        }
        // Hostile header counts never allocate or panic.
        let mut b = good.clone();
        b[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("exceeds limit"));
        let mut b = good.clone();
        b[8..12].copy_from_slice(&(MAX_SURFACE_VERTICES as u32).to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("truncated"));
    }

    #[test]
    fn surface_field_rejects_bad_field_payloads() {
        // Wrong value count for a Node field is refused on encode.
        let mut sf = sample_surface_field();
        sf.frames[0].fields[0].values.pop();
        assert!(sf.to_bytes().unwrap_err().contains("expected 4"));
        // Wrong value count for a TriangleCorner field is refused on encode.
        let mut sf = sample_surface_field();
        sf.frames[0].fields[1].values.push(1.0);
        assert!(sf.to_bytes().unwrap_err().contains("expected 12"));
        // Displacement length mismatch is refused on encode.
        let mut sf = sample_surface_field();
        sf.frames[0].displacements_m.pop();
        assert!(sf.to_bytes().is_err());
        // An invalid location byte is refused on decode.
        let sf = sample_surface_field();
        let bytes = sf.to_bytes().unwrap();
        let needle = b"Pa";
        let unit_at = bytes.windows(2).position(|w| w == needle).unwrap();
        let mut b = bytes.clone();
        b[unit_at + 2] = 9;
        assert!(WireSurfaceField::from_bytes(&b).unwrap_err().contains("invalid location byte 9"));
        // Over-long strings are refused on encode.
        let mut sf = sample_surface_field();
        sf.face_names[0] = "x".repeat(MAX_SURFACE_STRING_BYTES + 1);
        assert!(sf.to_bytes().is_err());
    }

    #[test]
    fn unit_conversion_helpers_are_exact() {
        assert_eq!(mm_to_m([100.0, 10.0, 10.0]), [0.1, 0.01, 0.01]);
        assert!((mm2_to_m2(100.0) - 1e-4).abs() < 1e-18);
        assert!((mm3_to_m3(10_000.0) - 1e-5).abs() < 1e-20);
    }

    #[test]
    fn staleness_chain_invalidates_only_downstream_stages() {
        let base = sample_study();
        let fp = "p2:0.2.0:abc123:def456";
        let k0 = compute_staleness_keys("geo-aaa", &base, fp);

        // Changing solver fingerprint keeps geometry, mesh, and stiffness hashes identical, changing only solve_hash.
        let k_fp = compute_staleness_keys("geo-aaa", &base, "p2:0.2.1:xyz999:def456");
        assert_eq!(k0.geometry_hash, k_fp.geometry_hash);
        assert_eq!(k0.mesh_hash, k_fp.mesh_hash);
        assert_eq!(k0.stiffness_hash, k_fp.stiffness_hash);
        assert_ne!(k0.solve_hash, k_fp.solve_hash);

        // Changing a load keeps geometry, mesh, and stiffness hashes identical, changing only solve_hash.
        let mut load_changed = base.clone();
        load_changed.loads =
            vec![WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Pull".into(), face_names: vec!["F2".into()], force_n: [2000.0, 0.0, 0.0] }];
        let k_load = compute_staleness_keys("geo-aaa", &load_changed, fp);
        assert_eq!(k0.geometry_hash, k_load.geometry_hash);
        assert_eq!(k0.mesh_hash, k_load.mesh_hash);
        assert_eq!(k0.stiffness_hash, k_load.stiffness_hash);
        assert_ne!(k0.solve_hash, k_load.solve_hash);

        // Changing material keeps geometry and mesh hashes, changes stiffness and solve.
        let mut mat_changed = base.clone();
        mat_changed.material.young_pa = 70e9;
        let k_mat = compute_staleness_keys("geo-aaa", &mat_changed, fp);
        assert_eq!(k0.geometry_hash, k_mat.geometry_hash);
        assert_eq!(k0.mesh_hash, k_mat.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_mat.stiffness_hash);
        assert_ne!(k0.solve_hash, k_mat.solve_hash);

        // Changing mesh size keeps geometry hash, changes mesh, stiffness, solve.
        let mut mesh_changed = base.clone();
        mesh_changed.mesh.target_size_m = Some(0.002);
        let k_mesh = compute_staleness_keys("geo-aaa", &mesh_changed, fp);
        assert_eq!(k0.geometry_hash, k_mesh.geometry_hash);
        assert_ne!(k0.mesh_hash, k_mesh.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_mesh.stiffness_hash);
        assert_ne!(k0.solve_hash, k_mesh.solve_hash);

        // Changing geometry changes all four.
        let k_geo = compute_staleness_keys("geo-bbb", &base, fp);
        assert_ne!(k0.geometry_hash, k_geo.geometry_hash);
        assert_ne!(k0.mesh_hash, k_geo.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_geo.stiffness_hash);
        assert_ne!(k0.solve_hash, k_geo.solve_hash);
    }

    #[test]
    fn wire_job_roundtrips_json() {
        let job = WireJob {
            fatigue: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            protocol_version: PROTOCOL_VERSION,
            job_id: "j1".into(),
            study_id: "s1".into(),
            geometry: WireGeometry {
                positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]],
                tri_indices: vec![[0, 1, 2]],
                tri_face: vec![0],
                faces: vec![WireFace {
                    persistent_name: "F1".into(),
                    inferred: true,
                    cad_area_m2: None,
                    analytic: Some(WireAnalyticSurface::Plane { point_m: [0.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0] }),
                }],
                cad_volume_m3: Some(1e-5),
                weld_distance_m: 1e-9,
            },
            material: sample_study().material,
            mesh: WireMeshSettings::default(),
            constraints: sample_study().constraints,
            loads: sample_study().loads,
            limits: WireLimits { max_threads: Some(4), max_dofs: Some(500_000), max_factor_entries: Some(50_000_000) },
            export_volume_vtu: false,
            analysis: WireAnalysisType::Static,
        };
        let encoded = serde_json::to_string(&job).unwrap();
        let decoded: WireJob = serde_json::from_str(&encoded).unwrap();
        assert_eq!(job, decoded);
    }

    #[test]
    fn protocol_golden_json_roundtrip() {
        let info = WireWorkerInfo {
            protocol_version: PROTOCOL_VERSION,
            worker_version: "0.2.0".into(),
            worker_git_rev: "deadbeef".into(),
            fieldcraft_rev: "cafebabe".into(),
            capabilities: WORKER_CAPABILITIES.iter().map(|s| (*s).into()).collect(),
        };
        assert_eq!(info.cache_fingerprint(), "p4:0.2.0:deadbeef:cafebabe");
        let info_json = serde_json::to_string(&info).unwrap();
        assert_eq!(serde_json::from_str::<WireWorkerInfo>(&info_json).unwrap(), info);

        let progress = WireProgress { stage: WireStage::RecoveringStress, message: "Recovering nodal stresses".into(), fraction: Some(0.85) };
        let prog_json = serde_json::to_string(&progress).unwrap();
        assert!(prog_json.contains(r#""stage":"recovering_stress""#));
        assert_eq!(serde_json::from_str::<WireProgress>(&prog_json).unwrap(), progress);

        let err = WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::UnderConstrained,
            message: "Body is not fully constrained against rigid-body motion".into(),
            owner: Some("Clamp".into()),
            hint: Some("Add a Fixed support or orthogonal displacement constraints".into()),
            free_motions: vec!["translation along Z".into(), "rotation about X".into()],
        };
        let err_json = serde_json::to_string(&err).unwrap();
        assert!(err_json.contains(r#""code":"under_constrained""#));
        assert_eq!(serde_json::from_str::<WireError>(&err_json).unwrap(), err);

        let summary = WireResultSummary {
            fatigue: None,
            volume_field_file: None,
            topology: None,
            drop_test: None,
            psd: None,
            cfd: None,
            nonlinear: None,
            transient_thermal: None,
            harmonic: None,
            body_summaries: Vec::new(),
            protocol_version: PROTOCOL_VERSION,
            job_id: "hash-1".into(),
            study_id: "study-1".into(),
            node_count: 1200,
            element_count: 600,
            dof_count: 3600,
            equation_count: 3500,
            factor_entries: 90_000,
            mesh_volume_m3: 1e-5,
            cad_volume_error_rel: Some(1e-6),
            min_scaled_jacobian: 0.72,
            straightened_edges: 0,
            unsnapped_vertices: 0,
            max_displacement_m: 5e-6,
            max_von_mises_pa: 12e6,
            min_safety_factor: Some(20.8),
            applied_force_n: [1000.0, 0.0, 0.0],
            reaction_force_n: [-1000.0, 0.0, 0.0],
            equilibrium_error_rel: 1e-12,
            strain_energy_j: 0.0025,
            mesh_elapsed_ms: 40,
            solve_elapsed_ms: 15,
            notes: Vec::new(),
            warnings: vec!["Thin wall detected".into()],
            surface_field_file: Some("surface_field.bin".into()),
            surface_max_von_mises_pa: 10e6,
            stress_is_nodal_averaged: true,
            worker_fingerprint: info.cache_fingerprint(),
            mesh_quality: None,
            displacement_requires_review: None,
            stress_requires_review: false,
            stress_jump: None,
            volume_vtu_file: None,
            modal: None,
            buckling: None,
            thermal: None,
            equilibrium_force_residual_n: None,
            equilibrium_force_scale_n: None,
            moment_equilibrium_error_rel: None,
            moment_equilibrium_residual_n_m: None,
        };
        let sum_json = serde_json::to_string(&summary).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&sum_json).unwrap(), summary);

        // Verify serde defaults allow older summary JSON without the 3 new trailing fields.
        let mut val: serde_json::Value = serde_json::from_str(&sum_json).unwrap();
        let obj = val.as_object_mut().unwrap();
        obj.remove("surface_max_von_mises_pa");
        obj.remove("stress_is_nodal_averaged");
        obj.remove("worker_fingerprint");
        let legacy: WireResultSummary = serde_json::from_value(val).unwrap();
        assert_eq!(legacy.surface_max_von_mises_pa, 0.0);
        assert!(!legacy.stress_is_nodal_averaged);
        assert!(legacy.worker_fingerprint.is_empty());
    }

    #[test]
    fn phase_2c_constraints_and_loads_roundtrip_with_snake_case_tags() {
        let constraints = vec![
            WireConstraint::Frictionless { face_refs: Vec::new(), name: "Slide".into(), face_names: vec!["F3".into()] },
            WireConstraint::Symmetry { face_refs: Vec::new(), name: "Mirror".into(), face_names: vec!["F4".into()], normal: None },
            WireConstraint::Symmetry { face_refs: Vec::new(), name: "MirrorN".into(), face_names: vec!["F4".into()], normal: Some([0.0, 1.0, 0.0]) },
            WireConstraint::Cylindrical {
                face_refs: Vec::new(),
                name: "Pin".into(),
                face_names: vec!["F5".into()],
                origin_m: Some([0.0, 0.0, 0.0]),
                axis: Some([0.0, 0.0, 1.0]),
                radial_m: Some(0.0),
                axial_m: None,
                tangential_m: Some(0.0),
            },
        ];
        let loads = vec![
            WireLoad::RemoteLoad {
                face_refs: Vec::new(),
                name: "Lever".into(),
                face_names: vec!["F6".into()],
                point_m: Some([0.1, 0.0, 0.0]),
                force_n: [0.0, -100.0, 0.0],
                moment_n_m: [0.0, 0.0, 5.0],
            },
            WireLoad::BearingLoad {
                face_refs: Vec::new(),
                name: "Bore".into(),
                face_names: vec!["F5".into()],
                origin_m: None,
                axis: None,
                force_n: [0.0, -500.0, 0.0],
            },
            WireLoad::Centrifugal { name: "Spin".into(), angular_velocity_rad_s: 314.0, point_m: [0.0; 3], axis: [0.0, 0.0, 1.0] },
        ];
        let json = serde_json::to_value((&constraints, &loads)).unwrap();
        let text = json.to_string();
        for tag in ["frictionless", "symmetry", "cylindrical", "remote_load", "bearing_load", "centrifugal"] {
            assert!(text.contains(&format!(r#""kind":"{tag}""#)), "missing tag {tag}: {text}");
        }
        // Unset optional fields are skipped, not written as null.
        assert!(json[0][1].get("normal").is_none());
        assert!(json[0][3].get("axial_m").is_none());
        assert!(json[1][1].get("origin_m").is_none() && json[1][1].get("axis").is_none());
        let back: (Vec<WireConstraint>, Vec<WireLoad>) = serde_json::from_value(json).unwrap();
        assert_eq!(back, (constraints, loads));

        // A remote load may omit force or moment (both default to zero).
        let only_moment: WireLoad =
            serde_json::from_str(r#"{"kind":"remote_load","name":"M","face_names":["F1"],"moment_n_m":[0.0,0.0,2.0]}"#).unwrap();
        assert_eq!(
            only_moment,
            WireLoad::RemoteLoad {
                face_refs: Vec::new(),
                name: "M".into(),
                face_names: vec!["F1".into()],
                point_m: None,
                force_n: [0.0; 3],
                moment_n_m: [0.0, 0.0, 2.0]
            }
        );
    }

    #[test]
    fn mesh_settings_local_sizes_and_layers_roundtrip_and_stay_absent_by_default() {
        // Defaults serialize exactly as Phase 2B did, so existing mesh hashes and goldens hold.
        let plain = serde_json::to_string(&WireMeshSettings::default()).unwrap();
        assert_eq!(plain, r#"{"target_size_m":null,"quadratic":true,"max_tets":500000}"#);
        let legacy: WireMeshSettings = serde_json::from_str(r#"{"target_size_m":0.002,"quadratic":false,"max_tets":10}"#).unwrap();
        assert_eq!(legacy.layers_through_thickness, None);
        assert!(legacy.local_sizes.is_empty());

        let mesh = WireMeshSettings {
            layers_through_thickness: Some(3.0),
            local_sizes: vec![WireLocalMeshSize {
                face_refs: Vec::new(),
                name: "Fillet".into(),
                face_names: vec!["F7".into(), "F8".into()],
                target_size_m: 0.0005,
            }],
            ..WireMeshSettings::default()
        };
        let json = serde_json::to_string(&mesh).unwrap();
        assert!(json.contains(r#""layers_through_thickness":3.0"#) && json.contains(r#""local_sizes":[{"name":"Fillet""#));
        assert_eq!(serde_json::from_str::<WireMeshSettings>(&json).unwrap(), mesh);
    }

    #[test]
    fn phase_2d_summary_fields_roundtrip_and_stay_absent_when_unset() {
        let quality = WireMeshQuality {
            min_scaled_jacobian: 0.31,
            mean_scaled_jacobian: 0.82,
            min_dihedral_deg: 9.5,
            max_dihedral_deg: 161.0,
            min_radius_ratio: 0.22,
            sliver_count: 2,
            inadmissible_count: 0,
            jacobian_bins: [0, 3, 10, 120, 900],
        };
        let jump = WireStressJumpStats {
            max_jump_pa: 4.0e6,
            max_jump_rel: 0.18,
            rms_jump_rel: 0.03,
            max_jump_pos_m: [0.01, 0.0, 0.005],
            max_jump_faces: vec!["F1:+z".into()],
            max_unaveraged_von_mises_pa: 31.0e6,
        };
        let json = serde_json::to_value(&quality).unwrap();
        assert_eq!(json["jacobian_bins"], serde_json::json!([0, 3, 10, 120, 900]));
        assert_eq!(serde_json::from_value::<WireMeshQuality>(json).unwrap(), quality);
        let jump_json = serde_json::to_value(&jump).unwrap();
        assert_eq!(serde_json::from_value::<WireStressJumpStats>(jump_json).unwrap(), jump);
        // Empty face list is skipped and defaults back.
        let bare = WireStressJumpStats { max_jump_faces: Vec::new(), ..jump.clone() };
        let bare_json = serde_json::to_value(&bare).unwrap();
        assert!(bare_json.get("max_jump_faces").is_none());
        assert_eq!(serde_json::from_value::<WireStressJumpStats>(bare_json).unwrap(), bare);

        // A Phase 2C summary (no Phase 2D keys) still parses, with the new fields absent.
        let legacy_json = r#"{"protocol_version":2,"job_id":"j","study_id":"s","node_count":1,"element_count":1,"dof_count":3,
            "equation_count":3,"factor_entries":9,"mesh_volume_m3":1e-6,"cad_volume_error_rel":null,"min_scaled_jacobian":0.5,
            "straightened_edges":0,"unsnapped_vertices":0,"max_displacement_m":1e-6,"max_von_mises_pa":1e6,"min_safety_factor":null,
            "applied_force_n":[1.0,0.0,0.0],"reaction_force_n":[-1.0,0.0,0.0],"equilibrium_error_rel":0.0,"strain_energy_j":0.0,
            "mesh_elapsed_ms":1,"solve_elapsed_ms":1,"warnings":[]}"#;
        let legacy: WireResultSummary = serde_json::from_str(legacy_json).unwrap();
        assert!(legacy.mesh_quality.is_none() && !legacy.stress_requires_review && legacy.stress_jump.is_none() && legacy.volume_vtu_file.is_none());
        let re = serde_json::to_string(&legacy).unwrap();
        for key in ["mesh_quality", "stress_requires_review", "stress_jump", "volume_vtu_file"] {
            assert!(!re.contains(key), "unset `{key}` must not be serialized: {re}");
        }

        let mut full = legacy;
        full.mesh_quality = Some(quality);
        full.stress_requires_review = true;
        full.stress_jump = Some(jump);
        full.volume_vtu_file = Some("mesh.vtu".into());
        let text = serde_json::to_string(&full).unwrap();
        assert!(text.contains(r#""volume_vtu_file":"mesh.vtu""#));
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), full);
    }

    #[test]
    fn export_volume_vtu_flag_is_skipped_when_off() {
        let mut job: WireJob = serde_json::from_value(serde_json::json!({
            "protocol_version": 2, "job_id": "j", "study_id": "s",
            "geometry": {"positions_m": [], "triangles": [], "tri_face": [], "faces": [], "cad_volume_m3": null},
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "mesh": {}, "constraints": [], "loads": []
        }))
        .unwrap();
        assert!(!job.export_volume_vtu);
        assert!(!serde_json::to_string(&job).unwrap().contains("export_volume_vtu"));
        job.export_volume_vtu = true;
        let text = serde_json::to_string(&job).unwrap();
        assert!(text.contains(r#""export_volume_vtu":true"#));
        assert_eq!(serde_json::from_str::<WireJob>(&text).unwrap(), job);
    }

    #[test]
    fn convergence_report_roundtrips_with_snake_case_verdicts() {
        let level = |label: &str, h: f64, s: f64| ConvergenceLevel {
            label: label.into(),
            target_size_m: h,
            element_count: 100,
            node_count: 200,
            dof_count: 600,
            max_displacement_m: 1e-5,
            tracked_von_mises_pa: s,
            global_max_von_mises_pa: s,
            max_unaveraged_von_mises_pa: s * 1.1,
            stress_jump_rel: 0.1,
            min_scaled_jacobian: 0.4,
            solve_hash: format!("hash-{label}"),
            elapsed_ms: 12,
            warnings: Vec::new(),
            stress_requires_review: false,
            displacement_requires_review: None,
        };
        for (verdict, tag) in [
            (ConvergenceVerdict::Converged, "converged"),
            (ConvergenceVerdict::Refining, "refining"),
            (ConvergenceVerdict::ProbablySingular, "probably_singular"),
        ] {
            let report = ConvergenceReport {
                study_id: "s".into(),
                body: "Bar".into(),
                tracked_target: None,
                levels: vec![level("Coarse", 0.003, 1e6), level("Medium", 0.002, 1.1e6), level("Fine", 0.0013, 1.2e6)],
                impact: None,
                disp_change_rel: 0.01,
                stress_change_rel: 0.08,
                verdict,
                safety_factor_withheld: verdict == ConvergenceVerdict::ProbablySingular,
                safety_factor: (verdict != ConvergenceVerdict::ProbablySingular).then_some(2.0),
                explanation: "why".into(),
            };
            let text = serde_json::to_string(&report).unwrap();
            assert!(text.contains(&format!(r#""verdict":"{tag}""#)), "{text}");
            assert!(!text.contains(r#""impact":"#));
            assert_eq!(serde_json::from_str::<ConvergenceReport>(&text).unwrap(), report);
        }
    }

    #[test]
    fn use_cad_material_defaults_off_and_material_changes_rehash_stiffness_and_solve() {
        let legacy_json = serde_json::to_value(sample_study()).unwrap();
        let mut obj = legacy_json.as_object().unwrap().clone();
        obj.remove("use_cad_material");
        let legacy: FeaStudy = serde_json::from_value(serde_json::Value::Object(obj)).unwrap();
        assert!(!legacy.use_cad_material);

        let fp = "p2:0.2.0:abc:def";
        let mut study = sample_study();
        let base = compute_staleness_keys("geo", &study, fp);
        // Same material through the explicit form: identical keys (caches survive).
        assert_eq!(compute_staleness_keys_with_material("geo", &study, &study.material, fp), base);

        study.use_cad_material = true;
        let cad_steel = study.material.clone();
        let mut cad_alu = study.material.clone();
        cad_alu.name = "Aluminum".into();
        cad_alu.young_pa = 69e9;
        let k_steel = compute_staleness_keys_with_material("geo", &study, &cad_steel, fp);
        let k_alu = compute_staleness_keys_with_material("geo", &study, &cad_alu, fp);
        assert_eq!(k_steel.mesh_hash, k_alu.mesh_hash, "a material change keeps the mesh");
        assert_ne!(k_steel.stiffness_hash, k_alu.stiffness_hash);
        assert_ne!(k_steel.solve_hash, k_alu.solve_hash);

        // Local mesh refinement re-meshes.
        let mut refined = sample_study();
        refined.mesh.local_sizes.push(WireLocalMeshSize {
            face_refs: Vec::new(),
            name: "R".into(),
            face_names: vec!["F1".into()],
            target_size_m: 0.001,
        });
        assert_ne!(compute_staleness_keys("geo", &refined, fp).mesh_hash, base.mesh_hash);
    }

    fn sample_modal_summary() -> WireModalSummary {
        let mode = |n: usize, hz: f64, rigid: bool| WireModeInfo {
            mode_number: n,
            frequency_hz: hz,
            eigenvalue: (hz * std::f64::consts::TAU) * (hz * std::f64::consts::TAU),
            is_rigid_body: rigid,
            participation: [0.1, 0.2, 0.3],
            effective_mass_kg: [0.01, 0.04, 0.09],
            effective_mass_ratio: [0.05, 0.2, 0.45],
            rotation_participation: [0.0, 0.0, 0.01],
            rotation_effective_mass: [0.0, 0.0, 1e-4],
        };
        WireModalSummary {
            total_mass_kg: 0.785,
            total_mass_axis_kg: [0.785, 0.785, 0.785],
            center_of_mass_m: [0.05, 0.005, 0.005],
            modes: vec![mode(1, 0.0, true), mode(2, 812.5, false)],
            cumulative_mass_ratio: [0.1, 0.4, 0.9],
            rigid_body_mode_count: 1,
            frequency_requires_review: Some(true),
        }
    }

    #[test]
    fn analysis_type_defaults_static_and_modal_roundtrips() {
        assert!(WireAnalysisType::default().is_static());
        let modal = WireAnalysisType::Modal { modes: 10, min_hz: Some(5.0), max_hz: None };
        let text = serde_json::to_string(&modal).unwrap();
        assert_eq!(text, r#"{"kind":"modal","modes":10,"min_hz":5.0}"#);
        assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).unwrap(), modal);
        // `modes` defaults to 6 when omitted.
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind":"modal"}"#).unwrap();
        assert_eq!(bare, WireAnalysisType::Modal { modes: default_modal_modes(), min_hz: None, max_hz: None });
        assert_eq!(default_modal_modes(), 6);
        assert!(bare.is_modal() && !bare.is_static());
        assert_eq!(serde_json::from_str::<WireAnalysisType>(r#"{"kind":"static"}"#).unwrap(), WireAnalysisType::Static);
    }

    #[test]
    fn static_study_and_job_omit_analysis_key_and_modal_roundtrips() {
        let study = sample_study();
        let text = serde_json::to_string(&study).unwrap();
        assert!(!text.contains("analysis"), "static studies keep the Phase 2 encoding: {text}");
        let mut modal = study.clone();
        modal.analysis = WireAnalysisType::Modal { modes: 8, min_hz: None, max_hz: Some(2000.0) };
        let text = serde_json::to_string(&modal).unwrap();
        assert!(text.contains(r#""analysis":{"kind":"modal","modes":8,"max_hz":2000.0}"#), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), modal);
    }

    #[test]
    fn modal_summary_roundtrips_and_is_omitted_for_static() {
        let modal = sample_modal_summary();
        let text = serde_json::to_string(&modal).unwrap();
        assert_eq!(serde_json::from_str::<WireModalSummary>(&text).unwrap(), modal);
        let mut legacy_modal = serde_json::to_value(&modal).unwrap();
        assert_eq!(legacy_modal["frequency_requires_review"], true);
        legacy_modal.as_object_mut().unwrap().remove("frequency_requires_review");
        let older: WireModalSummary = serde_json::from_value(legacy_modal.clone()).unwrap();
        assert_eq!(older.frequency_requires_review, None);
        assert_eq!(serde_json::to_value(older).unwrap(), legacy_modal);
        // Older workers may omit the rotation/rigid-body keys.
        let mut value = serde_json::to_value(&modal.modes[1]).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("is_rigid_body");
        obj.remove("rotation_participation");
        obj.remove("rotation_effective_mass");
        let legacy: WireModeInfo = serde_json::from_value(value).unwrap();
        assert!(!legacy.is_rigid_body);
        assert_eq!(legacy.rotation_participation, [0.0; 3]);
    }

    #[test]
    fn static_solve_hash_matches_phase2_formula() {
        let fp = "p2:0.2.0:abc:def";
        let study = sample_study();
        let keys = compute_staleness_keys("geo", &study, fp);
        let mesh = hash_stage("mesh", "geo", &study.mesh);
        let stiffness = hash_stage("stiffness", &mesh, &(&study.material, &study.constraints));
        let solve = hash_stage("solve", &stiffness, &(PROTOCOL_VERSION, fp, &study.loads));
        assert_eq!(keys, StalenessKeys { geometry_hash: "geo".into(), mesh_hash: mesh, stiffness_hash: stiffness, solve_hash: solve });
    }

    #[test]
    fn modal_parameters_invalidate_only_the_solve_hash() {
        let fp = "p2:0.2.0:abc:def";
        let base_study = sample_study();
        let base = compute_staleness_keys("geo", &base_study, fp);
        let with = |a: WireAnalysisType| {
            let mut s = base_study.clone();
            s.analysis = a;
            compute_staleness_keys("geo", &s, fp)
        };
        let m6 = with(WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None });
        let m8 = with(WireAnalysisType::Modal { modes: 8, min_hz: None, max_hz: None });
        let m6_lo = with(WireAnalysisType::Modal { modes: 6, min_hz: Some(10.0), max_hz: None });
        let m6_hi = with(WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: Some(500.0) });
        for k in [&m6, &m8, &m6_lo, &m6_hi] {
            assert_eq!(k.mesh_hash, base.mesh_hash);
            assert_eq!(k.stiffness_hash, base.stiffness_hash);
            assert_ne!(k.solve_hash, base.solve_hash, "static vs modal must not share a cache");
        }
        let solves = [&m6.solve_hash, &m8.solve_hash, &m6_lo.solve_hash, &m6_hi.solve_hash];
        for (i, a) in solves.iter().enumerate() {
            for b in &solves[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    fn sample_buckling_summary() -> WireBucklingSummary {
        WireBucklingSummary {
            modes: vec![WireBuckleModeInfo { mode_number: 1, load_factor: 3.25 }, WireBuckleModeInfo { mode_number: 2, load_factor: 12.5 }],
            negative_load_factors: vec![-4.0],
            shift: Some(1.0),
            below_shift: Some(0),
            conservative_warning: "Linear buckling over-predicts the collapse load".into(),
            critical_stress_pa: Some(2.1e8),
            critical_stress_to_yield: Some(0.84),
            load_factor_with_yielding: Some(2.7),
        }
    }

    #[test]
    fn yielding_limits_a_buckling_load_factor_only_downwards() {
        let mut b = sample_buckling_summary();
        assert_eq!((b.limited_by_yielding(3.25), b.limited_by_yielding(2.0)), (2.7, 2.0));
        b.load_factor_with_yielding = Some(f64::NAN);
        assert_eq!(b.limited_by_yielding(3.25), 3.25);
        b.load_factor_with_yielding = None;
        assert_eq!(b.limited_by_yielding(3.25), 3.25);
    }

    #[test]
    fn buckle_analysis_defaults_and_roundtrips() {
        let buckle = WireAnalysisType::Buckle { modes: 6, shift: Some(2.5) };
        let text = serde_json::to_string(&buckle).unwrap();
        assert_eq!(text, r#"{"kind":"buckle","modes":6,"shift":2.5}"#);
        assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).unwrap(), buckle);
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind":"buckle"}"#).unwrap();
        assert_eq!(bare, WireAnalysisType::Buckle { modes: default_buckle_modes(), shift: None });
        assert_eq!(default_buckle_modes(), 4);
        assert_eq!(serde_json::to_string(&bare).unwrap(), r#"{"kind":"buckle","modes":4}"#, "an unset shift is omitted");
        assert!(bare.is_buckle() && !bare.is_modal() && !bare.is_static());
        assert!(!WireAnalysisType::Static.is_buckle());

        let mut study = sample_study();
        study.analysis = buckle.clone();
        let text = serde_json::to_string(&study).unwrap();
        assert!(text.contains(r#""analysis":{"kind":"buckle","modes":6,"shift":2.5}"#), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), study);
    }

    #[test]
    fn buckling_summary_roundtrips_omits_empty_extras_and_is_absent_for_static() {
        let full = sample_buckling_summary();
        let text = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<WireBucklingSummary>(&text).unwrap(), full);

        let tension = WireBucklingSummary {
            modes: Vec::new(),
            negative_load_factors: Vec::new(),
            shift: None,
            below_shift: None,
            conservative_warning: "w".into(),
            critical_stress_pa: None,
            critical_stress_to_yield: None,
            load_factor_with_yielding: None,
        };
        let text = serde_json::to_string(&tension).unwrap();
        assert_eq!(text, r#"{"modes":[],"conservative_warning":"w"}"#);
        assert_eq!(serde_json::from_str::<WireBucklingSummary>(&text).unwrap(), tension);

        // A static summary carries no `buckling` key; a buckling one round-trips through it.
        let mut summary: WireResultSummary = serde_json::from_value(serde_json::json!({"protocol_version":2,"job_id":"j","study_id":"s",
            "node_count":4,"element_count":1,"dof_count":12,"equation_count":12,"factor_entries":1,"mesh_volume_m3":1e-6,
            "cad_volume_error_rel":null,"min_scaled_jacobian":0.5,"straightened_edges":0,"unsnapped_vertices":0,
            "max_displacement_m":1e-6,"max_von_mises_pa":1.0,"min_safety_factor":null,"applied_force_n":[0.0,0.0,0.0],
            "reaction_force_n":[0.0,0.0,0.0],"equilibrium_error_rel":0.0,"strain_energy_j":0.0,"mesh_elapsed_ms":1,
            "solve_elapsed_ms":1,"warnings":[]}))
        .unwrap();
        assert!(summary.buckling.is_none());
        assert!(!serde_json::to_string(&summary).unwrap().contains("buckling"));
        summary.buckling = Some(full);
        let text = serde_json::to_string(&summary).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), summary);
    }

    #[test]
    fn buckle_parameters_invalidate_only_the_solve_hash() {
        let fp = "p2:0.2.0:abc:def";
        let base_study = sample_study();
        let base = compute_staleness_keys("geo", &base_study, fp);
        let with = |a: WireAnalysisType| {
            let mut s = base_study.clone();
            s.analysis = a;
            compute_staleness_keys("geo", &s, fp)
        };
        let b4 = with(WireAnalysisType::Buckle { modes: 4, shift: None });
        let b6 = with(WireAnalysisType::Buckle { modes: 6, shift: None });
        let b4_shift = with(WireAnalysisType::Buckle { modes: 4, shift: Some(1.0) });
        let m4 = with(WireAnalysisType::Modal { modes: 4, min_hz: None, max_hz: None });
        for k in [&b4, &b6, &b4_shift] {
            assert_eq!(k.mesh_hash, base.mesh_hash);
            assert_eq!(k.stiffness_hash, base.stiffness_hash);
            assert_ne!(k.solve_hash, base.solve_hash, "static vs buckling must not share a cache");
            assert_ne!(k.solve_hash, m4.solve_hash, "modal vs buckling must not share a cache");
        }
        assert_ne!(b4.solve_hash, b6.solve_hash);
        assert_ne!(b4.solve_hash, b4_shift.solve_hash);
        // The buckling solve hash mixes the analysis exactly as the modal one does.
        let mut study = base_study.clone();
        study.analysis = WireAnalysisType::Buckle { modes: 4, shift: None };
        let expected = hash_stage("solve", &base.stiffness_hash, &(PROTOCOL_VERSION, fp, &study.loads, &study.analysis));
        assert_eq!(b4.solve_hash, expected);
    }

    #[test]
    fn surface_field_frame_accessor() {
        let field = sample_surface_field();
        assert!(field.frame(0).is_some());
        assert_eq!(field.frame(0), field.frame0());
        assert!(field.frame(field.frames.len()).is_none());
    }

    // ----- Phase 3C: tied multi-body assemblies -----

    fn two_body_study() -> FeaStudy {
        let mut study = sample_study();
        study.bodies = vec![
            FeaStudyBody {
                shell: None,
                key: FeaBodyKey { definition: "Block".into(), occurrence_path: vec![2] },
                label: "Block".into(),
                use_cad_material: false,
                material: None,
                mesh: None,
            },
            FeaStudyBody {
                shell: None,
                key: FeaBodyKey { definition: "Block".into(), occurrence_path: vec![4] },
                label: "Block (Part:2)".into(),
                use_cad_material: true,
                material: None,
                mesh: None,
            },
        ];
        study.ties = vec![WireTie {
            name: "Glue".into(),
            main: vec![WireFaceRef { body: 0, face: "F1:+y".into() }],
            secondary: vec![WireFaceRef { body: 1, face: "F1:-y".into() }],
            position_tolerance_m: None,
        }];
        study
    }

    #[test]
    fn face_refs_default_empty_and_resolve_names_on_body_zero() {
        // Older encodings (no face_refs) still parse and resolve to body 0.
        let c: WireConstraint = serde_json::from_str(r#"{"kind":"fixed","name":"Clamp","face_names":["F1","F2"]}"#).unwrap();
        assert!(c.face_refs().is_empty());
        assert_eq!(c.resolved_face_refs(), vec![WireFaceRef { body: 0, face: "F1".into() }, WireFaceRef { body: 0, face: "F2".into() }]);
        assert!(!serde_json::to_string(&c).unwrap().contains("face_refs"), "empty face_refs stay off the wire");

        // Multi-body items may carry face_refs only; they win over face_names.
        let l: WireLoad =
            serde_json::from_str(r#"{"kind":"pressure","name":"P","face_refs":[{"body":1,"face":"F3:+z"}],"pressure_pa":5.0}"#).unwrap();
        assert!(l.face_names().is_empty());
        assert_eq!(l.resolved_face_refs(), vec![WireFaceRef { body: 1, face: "F3:+z".into() }]);
        let both: WireConstraint =
            serde_json::from_str(r#"{"kind":"fixed","name":"C","face_names":["Shown"],"face_refs":[{"body":1,"face":"Real"}]}"#).unwrap();
        assert_eq!(both.resolved_face_refs(), vec![WireFaceRef { body: 1, face: "Real".into() }]);

        // Body loads have no faces.
        let mut g = WireLoad::Gravity { name: "G".into(), acceleration_m_s2: [0.0, 0.0, -9.81] };
        assert!(g.resolved_face_refs().is_empty() && g.faces_mut().is_none());

        let local: WireLocalMeshSize = serde_json::from_str(r#"{"name":"L","face_refs":[{"body":1,"face":"F1"}],"target_size_m":0.001}"#).unwrap();
        assert_eq!(local.resolved_face_refs(), vec![WireFaceRef { body: 1, face: "F1".into() }]);
    }

    #[test]
    fn multibody_study_and_job_roundtrip_and_single_body_encodings_stay_unchanged() {
        let single = sample_study();
        let text = serde_json::to_string(&single).unwrap();
        assert!(!text.contains("bodies") && !text.contains("ties"), "single-body studies keep their encoding: {text}");
        assert!(!single.is_multibody());

        let multi = two_body_study();
        assert!(multi.is_multibody());
        let text = serde_json::to_string(&multi).unwrap();
        assert!(text.contains(r#""occurrence_path":[4]"#) && text.contains(r#""ties":[{"name":"Glue""#), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), multi);

        // A minimal study body needs only its key.
        let body: FeaStudyBody = serde_json::from_str(r#"{"key":{"definition":"Block"}}"#).unwrap();
        assert!(body.key.occurrence_path.is_empty() && body.label.is_empty() && !body.use_cad_material && body.material.is_none());
        // Command-level inheritance distinguishes omitted `use_cad_material` from explicit overrides.
        assert!(FeaStudyBody::resolve_use_cad_material(None, false, true));
        assert!(!FeaStudyBody::resolve_use_cad_material(None, false, false));
        assert!(!FeaStudyBody::resolve_use_cad_material(None, true, true));
        assert!(!FeaStudyBody::resolve_use_cad_material(Some(false), false, true));
        assert!(FeaStudyBody::resolve_use_cad_material(Some(true), true, false));
        assert!(FeaStudyBody::resolve_use_cad_material(Some(true), false, false));

        // Summaries carry per-body results only when the worker sent them.
        let summary: WireBodySummary = serde_json::from_str(
            r#"{"id":"Block","node_count":10,"element_count":4,"max_displacement_m":1e-6,"max_von_mises_pa":2e6,"min_safety_factor":null}"#,
        )
        .unwrap();
        assert_eq!(summary.id, "Block");

        // Suggest-ties requests default their tolerance; responses roundtrip.
        let req: WireSuggestTiesRequest = serde_json::from_str(r#"{"protocol_version":2,"bodies":[]}"#).unwrap();
        assert!((req.tolerance_m - default_suggest_tolerance_m()).abs() < f64::EPSILON);
        let resp = WireSuggestTiesResponse {
            protocol_version: PROTOCOL_VERSION,
            suggestions: vec![WireTieSuggestion {
                main: WireFaceRef { body: 0, face: "F1:+y".into() },
                secondary: WireFaceRef { body: 1, face: "F1:-y".into() },
                main_body_id: "Block".into(),
                secondary_body_id: "Block (Part:2)".into(),
                gap_m: 0.0,
                overlap_area_m2: 1e-4,
                exact: true,
            }],
        };
        let text = serde_json::to_string(&resp).unwrap();
        assert_eq!(serde_json::from_str::<WireSuggestTiesResponse>(&text).unwrap(), resp);
    }

    #[test]
    fn single_body_staleness_is_unchanged_and_multibody_keys_cover_every_body() {
        let single = sample_study();
        let fp = "p2:fp";
        assert_eq!(
            compute_multibody_staleness_keys(&["geo".into()], std::slice::from_ref(&single.material), &single, fp),
            compute_staleness_keys_with_material("geo", &single, &single.material, fp),
            "a single-body study keys exactly as before"
        );

        let study = two_body_study();
        let hashes = vec!["geo-a".to_owned(), "geo-b".to_owned()];
        let mats = vec![study.material.clone(), study.material.clone()];
        let base = compute_multibody_staleness_keys(&hashes, &mats, &study, fp);
        assert_ne!(base, compute_staleness_keys_with_material("geo-a", &study, &study.material, fp));

        // Second body's geometry: everything re-keys.
        let moved = compute_multibody_staleness_keys(&["geo-a".into(), "geo-b2".into()], &mats, &study, fp);
        assert_ne!(moved.geometry_hash, base.geometry_hash);
        assert_ne!(moved.solve_hash, base.solve_hash);

        // Second body's material: stiffness and solve, not mesh.
        let mut soft = mats.clone();
        soft[1].young_pa = 70e9;
        let k = compute_multibody_staleness_keys(&hashes, &soft, &study, fp);
        assert_eq!(k.mesh_hash, base.mesh_hash);
        assert_ne!(k.stiffness_hash, base.stiffness_hash);

        // A body's mesh override re-meshes.
        let mut fine = study.clone();
        fine.bodies[1].mesh = Some(WireMeshSettings { target_size_m: Some(0.001), ..WireMeshSettings::default() });
        let k = compute_multibody_staleness_keys(&hashes, &mats, &fine, fp);
        assert_eq!(k.geometry_hash, base.geometry_hash);
        assert_ne!(k.mesh_hash, base.mesh_hash);

        // Ties re-assemble (stiffness) without re-meshing.
        let mut loose = study.clone();
        loose.ties[0].position_tolerance_m = Some(1e-3);
        let k = compute_multibody_staleness_keys(&hashes, &mats, &loose, fp);
        assert_eq!(k.mesh_hash, base.mesh_hash);
        assert_ne!(k.stiffness_hash, base.stiffness_hash);
        assert_ne!(k.solve_hash, base.solve_hash);

        // An instance key (not its world-name label) is what binds.
        let mut relabelled = study.clone();
        relabelled.bodies[1].label = "Block".into();
        assert_eq!(compute_multibody_staleness_keys(&hashes, &mats, &relabelled, fp), base, "labels are display only");
        let mut other_instance = study;
        other_instance.bodies[1].key.occurrence_path = vec![6];
        assert_ne!(compute_multibody_staleness_keys(&hashes, &mats, &other_instance, fp).geometry_hash, base.geometry_hash);
    }

    #[test]
    fn cad_volume_references_rekey_the_solid_mesh_per_body_in_study_order() {
        let keys = |study: &FeaStudy, volumes: &[Option<f64>]| {
            let count = study.bodies.len().max(1);
            let hashes = vec!["same-geometry".to_owned(); count];
            let materials = vec![study.material.clone(); count];
            compute_multibody_staleness_keys_with_volumes(&hashes, &materials, volumes, study, "fp")
        };
        let changed = |old: &StalenessKeys, new: StalenessKeys| {
            assert_eq!(new.geometry_hash, old.geometry_hash);
            assert_ne!(new.mesh_hash, old.mesh_hash);
            assert_ne!(new.stiffness_hash, old.stiffness_hash);
            assert_ne!(new.solve_hash, old.solve_hash);
        };
        let single = sample_study();
        let qualified = keys(&single, &[Some(1e-5)]);
        changed(&qualified, keys(&single, &[Some(1e-5_f64.next_up())]));
        changed(&qualified, keys(&single, &[None]));
        // The legacy key cannot establish whether any volume was supplied to the old job.
        let legacy = compute_staleness_keys("same-geometry", &single, "fp");
        changed(&legacy, qualified);
        changed(&legacy, keys(&single, &[None]));

        let pair = two_body_study();
        let base = keys(&pair, &[Some(1e-5), Some(2e-5)]);
        changed(&base, keys(&pair, &[Some(2e-5), Some(1e-5)]));
        changed(&base, keys(&pair, &[Some(1e-5), None]));
        changed(&keys(&pair, &[None, Some(2e-5)]), keys(&pair, &[Some(2e-5), None]));
        let mut renamed = pair.clone();
        renamed.bodies[1].label = "Another label".into();
        assert_eq!(base, keys(&renamed, &[Some(1e-5), Some(2e-5)]));

        let mut shell = single.clone();
        shell.shell = Some(WireShellSection { face_names: vec!["Skin".into()], offset: 0.0, thickness_m: 0.001 });
        let mut flow = single;
        flow.analysis = WireAnalysisType::cfd_default();
        for study in [shell, flow] {
            assert_eq!(keys(&study, &[Some(1e-5)]), compute_staleness_keys("same-geometry", &study, "fp"));
            assert_eq!(keys(&study, &[None]), keys(&study, &[Some(1e-5)]));
        }
    }

    #[test]
    fn tie_tolerance_stays_off_the_wire_when_default() {
        let text = serde_json::to_string(&WireTie {
            name: "T".into(),
            main: vec![WireFaceRef { body: 0, face: "a".into() }],
            secondary: vec![WireFaceRef { body: 1, face: "b".into() }],
            position_tolerance_m: None,
        })
        .unwrap();
        assert!(!text.contains("position_tolerance_m"), "{text}");
    }

    fn thermal_study() -> FeaStudy {
        let mut study = sample_study();
        study.analysis = WireAnalysisType::Thermal;
        study.material.conductivity_w_m_k = Some(50.0);
        study.constraints =
            vec![WireConstraint::Temperature { name: "Hot".into(), face_names: vec!["F1".into()], face_refs: Vec::new(), temperature_c: 100.0 }];
        study.loads = vec![WireLoad::Convection {
            name: "Air".into(),
            face_names: vec!["F2".into()],
            face_refs: Vec::new(),
            film_w_m2_k: 25.0,
            ambient_temp_c: 20.0,
        }];
        study
    }

    #[test]
    fn thermal_analysis_kinds_roundtrip_with_default_reference_temperature() {
        assert_eq!(serde_json::to_value(WireAnalysisType::Thermal).unwrap(), serde_json::json!({"kind": "thermal"}));
        let ts = WireAnalysisType::ThermalStress { reference_temp_c: default_reference_temp_c() };
        assert_eq!(serde_json::to_value(&ts).unwrap(), serde_json::json!({"kind": "thermal_stress", "reference_temp_c": 20.0}));
        let parsed: WireAnalysisType = serde_json::from_str(r#"{"kind":"thermal_stress"}"#).unwrap();
        assert_eq!(parsed, ts, "reference temperature defaults to 20 °C");
        let parsed: WireAnalysisType = serde_json::from_str(r#"{"kind":"thermal_stress","reference_temp_c":-40.5}"#).unwrap();
        assert_eq!(parsed, WireAnalysisType::ThermalStress { reference_temp_c: -40.5 });
        assert_eq!(serde_json::from_str::<WireAnalysisType>(r#"{"kind":"thermal"}"#).unwrap(), WireAnalysisType::Thermal);

        let kinds = [
            WireAnalysisType::Static,
            WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None },
            WireAnalysisType::Buckle { modes: 4, shift: None },
            WireAnalysisType::Thermal,
            ts,
        ];
        let flags: Vec<(bool, bool, bool, bool)> =
            kinds.iter().map(|k| (k.is_thermal(), k.is_thermal_stress(), k.uses_thermal(), k.uses_structural())).collect();
        assert_eq!(
            flags,
            vec![
                (false, false, false, true),
                (false, false, false, true),
                (false, false, false, true),
                (true, false, true, false),
                (false, true, true, true),
            ]
        );
    }

    #[test]
    fn thermal_material_bcs_and_loads_roundtrip_and_stay_off_the_wire_when_unset() {
        let plain = sample_study().material;
        let text = serde_json::to_string(&plain).unwrap();
        assert_eq!(text, r#"{"name":"Steel","young_pa":200000000000.0,"poisson":0.3,"density_kg_m3":7850.0,"yield_pa":250000000.0}"#);
        let mut hot = plain.clone();
        hot.conductivity_w_m_k = Some(50.0);
        hot.thermal_expansion_1_k = Some(12e-6);
        hot.reference_temp_c = Some(22.0);
        let text = serde_json::to_string(&hot).unwrap();
        assert!(text.contains(r#""conductivity_w_m_k":50.0"#) && text.contains(r#""thermal_expansion_1_k":0.000012"#), "{text}");
        assert_eq!(serde_json::from_str::<WireMaterial>(&text).unwrap(), hot);

        let bc: WireConstraint = serde_json::from_str(r#"{"kind":"temperature","name":"T","face_names":["F1"],"temperature_c":80.0}"#).unwrap();
        assert_eq!(bc.name(), "T");
        assert_eq!(bc.face_names(), ["F1".to_owned()].as_slice());
        assert!(bc.face_refs().is_empty());
        assert_eq!(bc.resolved_face_refs(), vec![WireFaceRef { body: 0, face: "F1".into() }]);
        assert!(bc.is_thermal());
        assert!(!WireConstraint::Fixed { name: "C".into(), face_names: Vec::new(), face_refs: Vec::new() }.is_thermal());
        let text = serde_json::to_string(&bc).unwrap();
        assert_eq!(text, r#"{"kind":"temperature","name":"T","face_names":["F1"],"temperature_c":80.0}"#);

        let refs = vec![WireFaceRef { body: 1, face: "top".into() }];
        let loads = vec![
            WireLoad::HeatFlux { name: "Sun".into(), face_names: Vec::new(), face_refs: refs.clone(), flux_w_m2: 1000.0 },
            WireLoad::Convection {
                name: "Air".into(),
                face_names: vec!["F2".into()],
                face_refs: Vec::new(),
                film_w_m2_k: 10.0,
                ambient_temp_c: 25.0,
            },
            WireLoad::HeatGeneration { name: "Coil".into(), body: Some(1), power_w_m3: 5e5 },
            WireLoad::HeatGeneration { name: "All".into(), body: None, power_w_m3: 1e3 },
        ];
        let text = serde_json::to_string(&loads).unwrap();
        assert!(text.contains(r#""kind":"heat_flux""#) && text.contains(r#""kind":"convection""#) && text.contains(r#""kind":"heat_generation""#));
        assert!(text.contains(r#"{"kind":"heat_generation","name":"All","power_w_m3":1000.0}"#), "absent body stays off the wire: {text}");
        assert_eq!(serde_json::from_str::<Vec<WireLoad>>(&text).unwrap(), loads);
        assert!(loads.iter().all(WireLoad::is_thermal));
        assert_eq!(loads[0].resolved_face_refs(), refs);
        assert_eq!(loads[1].face_names(), ["F2".to_owned()].as_slice());
        assert!(loads[2].face_names().is_empty() && loads[2].face_refs().is_empty());
        let mut gen_load = loads[2].clone();
        assert!(gen_load.faces_mut().is_none(), "heat generation is a body load");
        let mut flux = loads[0].clone();
        assert!(flux.faces_mut().is_some());
        assert!(!sample_study().loads[0].is_thermal());
    }

    #[test]
    fn thermal_summary_and_body_temperatures_roundtrip_and_are_absent_otherwise() {
        let thermal = WireThermalSummary {
            min_temperature_c: 20.0,
            max_temperature_c: 100.0,
            max_heat_flux_w_m2: 4e4,
            total_heat_in_w: 12.5,
            total_heat_out_w: 12.4,
            heat_balance_error_rel: 0.008,
            reference_temp_c: None,
            body_reference_temps_c: Vec::new(),
            heat_balance_abs_w: None,
            heat_flow_negligible: false,
            boundary_heat_flows: Vec::new(),
        };
        let text = serde_json::to_string(&thermal).unwrap();
        assert!(!text.contains("reference_temp_c"), "{text}");
        assert_eq!(serde_json::from_str::<WireThermalSummary>(&text).unwrap(), thermal);
        let with_ref = WireThermalSummary { reference_temp_c: Some(20.0), ..thermal };
        assert_eq!(serde_json::from_str::<WireThermalSummary>(&serde_json::to_string(&with_ref).unwrap()).unwrap(), with_ref);

        let body = WireBodySummary {
            id: "A".into(),
            node_count: 1,
            element_count: 1,
            max_displacement_m: 0.0,
            max_von_mises_pa: 0.0,
            min_safety_factor: None,
            min_temperature_c: None,
            max_temperature_c: None,
        };
        let text = serde_json::to_string(&body).unwrap();
        assert!(!text.contains("temperature"), "{text}");
        let hot = WireBodySummary { min_temperature_c: Some(20.0), max_temperature_c: Some(90.0), ..body };
        assert_eq!(serde_json::from_str::<WireBodySummary>(&serde_json::to_string(&hot).unwrap()).unwrap(), hot);
        // Thermal field names are distinct, stable strings.
        let names = [FIELD_TEMPERATURE, FIELD_HEAT_FLUX_MAG, FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z];
        assert_eq!(names, ["temperature", "heat_flux_mag", "heat_flux_x", "heat_flux_y", "heat_flux_z"]);
    }

    #[test]
    fn thermal_settings_invalidate_stiffness_or_solve_but_never_the_mesh() {
        let fp = "p2:fp";
        let base_static = sample_study();
        let static_keys = compute_staleness_keys("geo", &base_static, fp);
        let mesh = hash_stage("mesh", "geo", &base_static.mesh);
        let stiffness = hash_stage("stiffness", &mesh, &(&base_static.material, &base_static.constraints));
        assert_eq!(static_keys.stiffness_hash, stiffness, "unset thermal properties leave static keys unchanged");

        // Thermal material properties re-key stiffness and solve.
        for edit in [
            |m: &mut WireMaterial| m.conductivity_w_m_k = Some(16.0),
            |m: &mut WireMaterial| m.thermal_expansion_1_k = Some(17e-6),
            |m: &mut WireMaterial| m.reference_temp_c = Some(25.0),
        ] {
            let mut st = base_static.clone();
            edit(&mut st.material);
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!(k.mesh_hash, static_keys.mesh_hash);
            assert_ne!(k.stiffness_hash, static_keys.stiffness_hash);
            assert_ne!(k.solve_hash, static_keys.solve_hash);
        }

        let thermal = thermal_study();
        let base = compute_staleness_keys("geo", &thermal, fp);
        // Analysis kind and reference temperature: solve only.
        let mut ts = thermal.clone();
        ts.analysis = WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        let k_ts = compute_staleness_keys("geo", &ts, fp);
        assert_eq!((k_ts.mesh_hash.as_str(), k_ts.stiffness_hash.as_str()), (base.mesh_hash.as_str(), base.stiffness_hash.as_str()));
        assert_ne!(k_ts.solve_hash, base.solve_hash);
        ts.analysis = WireAnalysisType::ThermalStress { reference_temp_c: 30.0 };
        assert_ne!(compute_staleness_keys("geo", &ts, fp).solve_hash, k_ts.solve_hash);

        // Thermal BCs and loads: solve (via stiffness for BCs), never the mesh.
        let mut hotter = thermal.clone();
        if let Some(WireConstraint::Temperature { temperature_c, .. }) = hotter.constraints.first_mut() {
            *temperature_c = 120.0;
        }
        let k = compute_staleness_keys("geo", &hotter, fp);
        assert_eq!(k.mesh_hash, base.mesh_hash);
        assert_ne!(k.solve_hash, base.solve_hash);
        let mut windy = thermal.clone();
        windy.loads.push(WireLoad::HeatFlux { name: "Q".into(), face_names: vec!["F3".into()], face_refs: Vec::new(), flux_w_m2: 500.0 });
        let k = compute_staleness_keys("geo", &windy, fp);
        assert_eq!((k.mesh_hash.as_str(), k.stiffness_hash.as_str()), (base.mesh_hash.as_str(), base.stiffness_hash.as_str()));
        assert_ne!(k.solve_hash, base.solve_hash);
        let mut gen_study = thermal.clone();
        gen_study.loads.push(WireLoad::HeatGeneration { name: "G".into(), body: None, power_w_m3: 1e4 });
        assert_ne!(compute_staleness_keys("geo", &gen_study, fp).solve_hash, base.solve_hash);

        // The multi-body path keys thermal materials too.
        let study = two_body_study();
        let hashes = vec!["geo-a".to_owned(), "geo-b".to_owned()];
        let mats = vec![study.material.clone(), study.material.clone()];
        let mb = compute_multibody_staleness_keys(&hashes, &mats, &study, fp);
        let mut conductive = mats.clone();
        conductive[1].conductivity_w_m_k = Some(385.0);
        let k = compute_multibody_staleness_keys(&hashes, &conductive, &study, fp);
        assert_eq!(k.mesh_hash, mb.mesh_hash);
        assert_ne!(k.stiffness_hash, mb.stiffness_hash);
        let mut thermal_mb = study.clone();
        thermal_mb.analysis = WireAnalysisType::Thermal;
        let k = compute_multibody_staleness_keys(&hashes, &mats, &thermal_mb, fp);
        assert_eq!(k.stiffness_hash, mb.stiffness_hash);
        assert_ne!(k.solve_hash, mb.solve_hash);
    }

    #[test]
    fn thermal_jobs_roundtrip_and_static_job_json_is_unchanged() {
        let study = thermal_study();
        let text = serde_json::to_string(&study).unwrap();
        assert!(text.contains(r#""analysis":{"kind":"thermal"}"#), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), study);
        let plain = serde_json::to_string(&sample_study()).unwrap();
        assert!(!plain.contains("analysis") && !plain.contains("conductivity") && !plain.contains("temperature"), "{plain}");
    }
}

#[cfg(test)]
mod nonlinear_tests {
    use super::*;

    fn study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "nl".into(),
            name: "Clip".into(),
            body: "Body1".into(),
            material: WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: Some(7850.0),
                yield_pa: Some(250e6),
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: WireMeshSettings::default(),
            constraints: vec![WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp".into(), face_names: vec!["F1".into()] }],
            loads: vec![WireLoad::ForceOnFaces {
                face_refs: Vec::new(),
                name: "Push".into(),
                face_names: vec!["F2".into()],
                force_n: [0.0, 0.0, -50.0],
            }],
            limits: WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::Static,
        }
    }

    fn two_bodies(mut s: FeaStudy) -> FeaStudy {
        let body = |path: u64, label: &str| FeaStudyBody {
            shell: None,
            key: FeaBodyKey { definition: "Block".into(), occurrence_path: vec![path] },
            label: label.into(),
            use_cad_material: false,
            material: None,
            mesh: None,
        };
        s.bodies = vec![body(1, "Block"), body(2, "Block (Part:2)")];
        s
    }

    fn contact() -> WireContact {
        WireContact {
            name: "Contact 1".into(),
            main: vec![WireFaceRef { body: 0, face: "F1:+z".into() }],
            secondary: vec![WireFaceRef { body: 1, face: "F1:-z".into() }],
            friction: 0.0,
            penalty_scale: None,
        }
    }

    #[test]
    fn nonlinear_analysis_defaults_and_roundtrips() {
        let a: WireAnalysisType = serde_json::from_str(r#"{"kind":"nonlinear_static"}"#).unwrap();
        assert_eq!(a, WireAnalysisType::nonlinear_default());
        assert_eq!(
            a,
            WireAnalysisType::NonlinearStatic {
                nonlinear_geometry: true,
                initial_increment: 0.25,
                max_increments: 40,
                line_search: false,
                arc_length: None,
                preload_loads: Vec::new()
            }
        );
        assert!(a.is_nonlinear() && a.uses_structural() && !a.uses_thermal() && !a.is_static() && !a.is_thermal());
        assert_eq!((default_initial_increment(), default_max_increments()), (0.25, 40));
        let custom = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: false,
            initial_increment: 0.1,
            max_increments: 80,
            line_search: true,
            arc_length: None,
            preload_loads: Vec::new(),
        };
        let text = serde_json::to_string(&custom).unwrap();
        assert!(text.contains(r#""kind":"nonlinear_static""#) && text.contains(r#""line_search":true"#), "{text}");
        assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).unwrap(), custom);
        for other in [WireAnalysisType::Static, WireAnalysisType::Thermal, WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None }] {
            assert!(!other.is_nonlinear());
        }
    }

    #[test]
    fn contacts_and_hardening_stay_off_the_wire_when_unset_and_roundtrip_when_set() {
        let plain = serde_json::to_string(&study()).unwrap();
        assert!(!plain.contains("contacts") && !plain.contains("hardening"), "{plain}");
        let c: WireContact = serde_json::from_str(r#"{"name":"C","main":[{"body":0,"face":"F1"}],"secondary":[{"body":1,"face":"F2"}]}"#).unwrap();
        assert_eq!((c.friction, c.penalty_scale), (0.0, None));
        let text = serde_json::to_string(&c).unwrap();
        assert!(text.contains(r#""friction":0.0"#) && !text.contains("penalty_scale"), "{text}");

        let mut s = two_bodies(study());
        s.analysis = WireAnalysisType::nonlinear_default();
        s.material.hardening_modulus_pa = Some(2e9);
        s.contacts = vec![WireContact { friction: 0.3, penalty_scale: Some(10.0), ..contact() }];
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains(r#""hardening_modulus_pa":2000000000.0"#) && text.contains(r#""penalty_scale":10.0"#), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), s);

        // Jobs carry the contacts too, and drop the key when there are none.
        let job = |contacts: Vec<WireContact>| WireJob {
            fatigue: None,
            shell: None,
            contacts,
            bodies: Vec::new(),
            ties: Vec::new(),
            protocol_version: PROTOCOL_VERSION,
            job_id: "j".into(),
            study_id: "s".into(),
            geometry: WireGeometry {
                positions_m: Vec::new(),
                tri_indices: Vec::new(),
                tri_face: Vec::new(),
                faces: Vec::new(),
                cad_volume_m3: None,
                weld_distance_m: 1e-9,
            },
            material: study().material,
            mesh: WireMeshSettings::default(),
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: WireLimits::default(),
            export_volume_vtu: false,
            analysis: WireAnalysisType::nonlinear_default(),
        };
        assert!(!serde_json::to_string(&job(Vec::new())).unwrap().contains("contacts"));
        let with = job(vec![contact()]);
        let text = serde_json::to_string(&with).unwrap();
        assert!(text.contains(r#""contacts":[{"name":"Contact 1""#), "{text}");
        assert_eq!(serde_json::from_str::<WireJob>(&text).unwrap(), with);
    }

    #[test]
    fn nonlinear_summary_roundtrips_and_omits_empty_contacts() {
        let point = |lf: f64| WireIncrementPoint {
            load_factor: lf,
            max_displacement_m: lf * 1e-3,
            max_von_mises_pa: lf * 3e8,
            reaction_force_mag_n: lf * 50.0,
            iterations: 3,
        };
        let mut nl = WireNonlinearSummary {
            nonlinear_geometry: true,
            converged_increments: 4,
            total_iterations: 12,
            cutbacks: 1,
            final_load_factor: 1.0,
            max_plastic_strain: 0.012,
            history: vec![point(0.25), point(0.5), point(0.75), point(1.0)],
            contacts: Vec::new(),
        };
        let text = serde_json::to_string(&nl).unwrap();
        assert!(!text.contains("contacts"), "{text}");
        assert_eq!(serde_json::from_str::<WireNonlinearSummary>(&text).unwrap(), nl);
        nl.contacts = vec![WireContactSummary {
            name: "Contact 1".into(),
            closed_nodes: 40,
            open_nodes: 8,
            max_pressure_pa: 12e6,
            normal_force_n: 49.5,
            max_penetration_m: 2e-7,
        }];
        let text = serde_json::to_string(&nl).unwrap();
        assert_eq!(serde_json::from_str::<WireNonlinearSummary>(&text).unwrap(), nl);
        assert_eq!((FIELD_PLASTIC_STRAIN, FIELD_CONTACT_PRESSURE), ("plastic_strain", "contact_pressure"));
    }

    #[test]
    fn nonlinear_settings_contacts_and_hardening_rekey_only_what_they_change() {
        let fp = "p2:fp";
        let base = study();
        let keys = compute_staleness_keys("geo", &base, fp);
        // Unchanged for studies without the Phase 4A settings.
        let mesh = hash_stage("mesh", "geo", &base.mesh);
        let stiffness = hash_stage("stiffness", &mesh, &(&base.material, &base.constraints));
        let solve = hash_stage("solve", &stiffness, &(PROTOCOL_VERSION, fp, &base.loads));
        assert_eq!((keys.stiffness_hash.as_str(), keys.solve_hash.as_str()), (stiffness.as_str(), solve.as_str()));

        // Nonlinear analysis and its settings: solve only.
        let mut nl = base.clone();
        nl.analysis = WireAnalysisType::nonlinear_default();
        let k_nl = compute_staleness_keys("geo", &nl, fp);
        assert_eq!((k_nl.mesh_hash.as_str(), k_nl.stiffness_hash.as_str()), (keys.mesh_hash.as_str(), keys.stiffness_hash.as_str()));
        assert_ne!(k_nl.solve_hash, keys.solve_hash);
        let mut finer = nl.clone();
        finer.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.1,
            max_increments: 40,
            line_search: false,
            arc_length: None,
            preload_loads: Vec::new(),
        };
        assert_ne!(compute_staleness_keys("geo", &finer, fp).solve_hash, k_nl.solve_hash);

        // Hardening: stiffness and solve, never the mesh.
        let mut hard = nl.clone();
        hard.material.hardening_modulus_pa = Some(1e9);
        let k = compute_staleness_keys("geo", &hard, fp);
        assert_eq!(k.mesh_hash, k_nl.mesh_hash);
        assert_ne!(k.stiffness_hash, k_nl.stiffness_hash);
        assert_ne!(k.solve_hash, k_nl.solve_hash);

        // Contacts (and their friction): solve only, on the multi-body path too.
        let mb = two_bodies(nl.clone());
        let hashes = vec!["geo-a".to_owned(), "geo-b".to_owned()];
        let mats = vec![mb.material.clone(), mb.material.clone()];
        let k0 = compute_multibody_staleness_keys(&hashes, &mats, &mb, fp);
        let mut touching = mb.clone();
        touching.contacts = vec![contact()];
        let k1 = compute_multibody_staleness_keys(&hashes, &mats, &touching, fp);
        assert_eq!((k1.mesh_hash.as_str(), k1.stiffness_hash.as_str()), (k0.mesh_hash.as_str(), k0.stiffness_hash.as_str()));
        assert_ne!(k1.solve_hash, k0.solve_hash);
        touching.contacts[0].friction = 0.2;
        assert_ne!(compute_multibody_staleness_keys(&hashes, &mats, &touching, fp).solve_hash, k1.solve_hash);
        let single = compute_staleness_keys("geo", &touching, fp);
        assert_ne!(single.solve_hash, compute_staleness_keys("geo", &mb, fp).solve_hash);
    }
}

#[cfg(test)]
mod transient_harmonic_tests {
    use super::*;

    fn study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "tr".into(),
            name: "Heat sink".into(),
            body: "Body1".into(),
            material: WireMaterial {
                name: "Aluminum".into(),
                young_pa: 69e9,
                poisson: 0.33,
                density_kg_m3: Some(2700.0),
                yield_pa: Some(275e6),
                conductivity_w_m_k: Some(167.0),
                thermal_expansion_1_k: Some(23.6e-6),
                reference_temp_c: None,
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
            },
            mesh: WireMeshSettings::default(),
            constraints: vec![WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp".into(), face_names: vec!["F1".into()] }],
            loads: vec![WireLoad::ForceOnFaces {
                face_refs: Vec::new(),
                name: "Shake".into(),
                face_names: vec!["F2".into()],
                force_n: [0.0, 0.0, -10.0],
            }],
            limits: WireLimits::default(),
            use_cad_material: false,
            analysis: WireAnalysisType::Static,
        }
    }

    fn transient() -> WireAnalysisType {
        WireAnalysisType::TransientThermal { end_time_s: 60.0, dt_s: 1.0, initial_temp_c: 20.0, theta: 1.0 }
    }

    fn harmonic() -> WireAnalysisType {
        WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 500.0, points: 25, damping_ratio: 0.02, log_spacing: false }
    }

    #[test]
    fn transient_and_harmonic_defaults_flags_and_roundtrips() {
        let t: WireAnalysisType = serde_json::from_str(r#"{"kind":"transient_thermal","end_time_s":60.0,"dt_s":1.0}"#).unwrap();
        assert_eq!(t, transient());
        assert!(t.is_transient_thermal() && t.uses_thermal() && !t.uses_structural());
        assert!(!t.is_thermal() && !t.is_static() && !t.is_harmonic() && !t.is_nonlinear());
        let h: WireAnalysisType = serde_json::from_str(r#"{"kind":"harmonic","start_hz":10.0,"stop_hz":500.0}"#).unwrap();
        assert_eq!(h, harmonic());
        assert!(h.is_harmonic() && h.uses_structural() && !h.uses_thermal() && !h.is_modal() && !h.is_transient_thermal());
        assert_eq!((default_theta(), default_harmonic_points(), default_damping_ratio()), (1.0, 25, 0.02));

        let custom_t = WireAnalysisType::TransientThermal { end_time_s: 3600.0, dt_s: 10.0, initial_temp_c: -5.0, theta: 0.5 };
        let text = serde_json::to_string(&custom_t).unwrap();
        assert!(text.contains(r#""kind":"transient_thermal""#) && text.contains(r#""theta":0.5"#), "{text}");
        assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).unwrap(), custom_t);
        let custom_h = WireAnalysisType::Harmonic { start_hz: 1.0, stop_hz: 1e4, points: 80, damping_ratio: 0.05, log_spacing: true };
        let text = serde_json::to_string(&custom_h).unwrap();
        assert!(text.contains(r#""kind":"harmonic""#) && text.contains(r#""log_spacing":true"#), "{text}");
        assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).unwrap(), custom_h);

        // The older kinds keep their flags.
        assert!(WireAnalysisType::Thermal.uses_thermal() && !WireAnalysisType::Thermal.uses_structural());
        assert!(WireAnalysisType::nonlinear_default().uses_structural() && WireAnalysisType::Static.uses_structural());
        assert!(WireAnalysisType::ThermalStress { reference_temp_c: 20.0 }.uses_structural());
        // Missing required settings are refused rather than guessed.
        assert!(serde_json::from_str::<WireAnalysisType>(r#"{"kind":"transient_thermal","dt_s":1.0}"#).is_err());
        assert!(serde_json::from_str::<WireAnalysisType>(r#"{"kind":"harmonic","start_hz":10.0}"#).is_err());
    }

    #[test]
    fn specific_heat_stays_off_the_wire_when_unset_and_roundtrips_when_set() {
        let plain = serde_json::to_string(&study().material).unwrap();
        assert!(!plain.contains("specific_heat"), "{plain}");
        let mut s = study();
        s.material.specific_heat_j_kg_k = Some(896.0);
        s.analysis = transient();
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains(r#""specific_heat_j_kg_k":896.0"#) && text.contains("transient_thermal"), "{text}");
        assert_eq!(serde_json::from_str::<FeaStudy>(&text).unwrap(), s);
        let m: WireMaterial = serde_json::from_str(r#"{"name":"M","young_pa":1e9,"poisson":0.3}"#).unwrap();
        assert_eq!(m.specific_heat_j_kg_k, None);
    }

    fn sample_transient_summary() -> WireTransientThermalSummary {
        let point = |t: f64| WireTimeTempPoint { time_s: t, min_temperature_c: 20.0, max_temperature_c: 20.0 + t };
        WireTransientThermalSummary {
            end_time_s: 60.0,
            dt_s: 1.0,
            initial_temp_c: 20.0,
            step_count: 60,
            min_temperature_c: 20.0,
            max_temperature_c: 80.0,
            history: vec![point(0.0), point(30.0), point(60.0)],
            actual_dt_s: None,
            overall_min_temperature_c: None,
            overall_max_temperature_c: None,
        }
    }

    fn sample_harmonic_summary() -> WireHarmonicSummary {
        let point = |f: f64, a: f64, p: f64| WireHarmonicPoint { frequency_hz: f, max_amplitude_m: a, phase_deg: p };
        WireHarmonicSummary {
            start_hz: 10.0,
            stop_hz: 500.0,
            damping_ratio: 0.02,
            peak_frequency_hz: 255.0,
            peak_amplitude_m: 4e-4,
            sweep: vec![point(10.0, 1e-5, 0.0), point(255.0, 4e-4, -90.0), point(500.0, 2e-6, -178.0)],
        }
    }

    #[test]
    fn transient_and_harmonic_summaries_roundtrip_and_stay_off_older_summaries() {
        let tr = sample_transient_summary();
        let text = serde_json::to_string(&tr).unwrap();
        assert!(text.contains(r#""step_count":60"#) && text.contains(r#""history":[{"time_s":0.0"#), "{text}");
        assert_eq!(serde_json::from_str::<WireTransientThermalSummary>(&text).unwrap(), tr);
        let h = sample_harmonic_summary();
        let text = serde_json::to_string(&h).unwrap();
        assert!(text.contains(r#""peak_frequency_hz":255.0"#) && text.contains(r#""phase_deg":-90.0"#), "{text}");
        assert_eq!(serde_json::from_str::<WireHarmonicSummary>(&text).unwrap(), h);

        let base: WireResultSummary = serde_json::from_value(serde_json::json!({"protocol_version":2,"job_id":"j","study_id":"s",
            "node_count":4,"element_count":1,"dof_count":12,"equation_count":12,"factor_entries":1,"mesh_volume_m3":1e-6,
            "cad_volume_error_rel":null,"min_scaled_jacobian":0.5,"straightened_edges":0,"unsnapped_vertices":0,
            "max_displacement_m":1e-6,"max_von_mises_pa":1.0,"min_safety_factor":null,"applied_force_n":[0.0,0.0,0.0],
            "reaction_force_n":[0.0,0.0,0.0],"equilibrium_error_rel":0.0,"strain_energy_j":0.0,"mesh_elapsed_ms":1,
            "solve_elapsed_ms":1,"warnings":[]}))
        .unwrap();
        assert!(base.transient_thermal.is_none() && base.harmonic.is_none());
        let text = serde_json::to_string(&base).unwrap();
        assert!(!text.contains("transient_thermal") && !text.contains("harmonic"), "{text}");
        let full = WireResultSummary { transient_thermal: Some(tr), harmonic: Some(h), ..base };
        let text = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), full);
    }

    #[test]
    fn harmonic_peak_index_finds_the_resonance_frame() {
        let h = sample_harmonic_summary();
        assert_eq!(h.peak_index(), Some(1));
        let off_grid = WireHarmonicSummary { peak_frequency_hz: 480.0, ..h.clone() };
        assert_eq!(off_grid.peak_index(), Some(2), "nearest sweep point");
        let nan = WireHarmonicSummary { peak_frequency_hz: f64::NAN, ..h.clone() };
        assert_eq!(nan.peak_index(), Some(1), "largest amplitude");
        let mut hostile = h.clone();
        hostile.sweep[0].frequency_hz = f64::NAN;
        hostile.sweep[2].max_amplitude_m = f64::INFINITY;
        assert_eq!(hostile.peak_index(), Some(1));
        assert_eq!(WireHarmonicSummary { sweep: Vec::new(), ..h }.peak_index(), None);
    }

    #[test]
    fn specific_heat_and_transient_harmonic_settings_rekey_only_what_they_change() {
        let fp = "p2:fp";
        let base = study();
        let keys = compute_staleness_keys("geo", &base, fp);
        // Exactly the Phase 2 hashes without the Phase 4C settings.
        let mesh = hash_stage("mesh", "geo", &base.mesh);
        let stiffness = hash_stage("stiffness", &mesh, &(&base.material, &base.constraints));
        let solve = hash_stage("solve", &stiffness, &(PROTOCOL_VERSION, fp, &base.loads));
        assert_eq!(
            (keys.mesh_hash.as_str(), keys.stiffness_hash.as_str(), keys.solve_hash.as_str()),
            (mesh.as_str(), stiffness.as_str(), solve.as_str())
        );

        // Specific heat: stiffness and solve, never the mesh.
        let mut cp = base.clone();
        cp.material.specific_heat_j_kg_k = Some(896.0);
        let k_cp = compute_staleness_keys("geo", &cp, fp);
        assert_eq!(k_cp.mesh_hash, keys.mesh_hash);
        assert_ne!(k_cp.stiffness_hash, keys.stiffness_hash);
        assert_ne!(k_cp.solve_hash, keys.solve_hash);

        // Transient thermal and harmonic analyses and their settings: solve only.
        for (analysis, tweaked) in [
            (transient(), WireAnalysisType::TransientThermal { end_time_s: 60.0, dt_s: 0.5, initial_temp_c: 20.0, theta: 1.0 }),
            (harmonic(), WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 500.0, points: 25, damping_ratio: 0.05, log_spacing: false }),
        ] {
            let mut a = base.clone();
            a.analysis = analysis;
            let k_a = compute_staleness_keys("geo", &a, fp);
            assert_eq!((k_a.mesh_hash.as_str(), k_a.stiffness_hash.as_str()), (keys.mesh_hash.as_str(), keys.stiffness_hash.as_str()));
            assert_ne!(k_a.solve_hash, keys.solve_hash);
            let mut b = a.clone();
            b.analysis = tweaked;
            let k_b = compute_staleness_keys("geo", &b, fp);
            assert_eq!(k_b.stiffness_hash, k_a.stiffness_hash);
            assert_ne!(k_b.solve_hash, k_a.solve_hash);
        }
        let mut log = base.clone();
        log.analysis = harmonic();
        let k_lin = compute_staleness_keys("geo", &log, fp);
        log.analysis = WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 500.0, points: 25, damping_ratio: 0.02, log_spacing: true };
        assert_ne!(compute_staleness_keys("geo", &log, fp).solve_hash, k_lin.solve_hash);
    }
}

#[cfg(test)]
mod phase5c_tests {
    use super::*;

    fn bare_study() -> FeaStudy {
        serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "body": "Body1",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "yield_pa": 250e6},
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F2"], "force_n": [1000.0, 0.0, 0.0]}]
        }))
        .unwrap()
    }

    fn fatigue() -> WireFatigueConfig {
        WireFatigueConfig {
            load_ratio: -1.0,
            ultimate_pa: 400e6,
            endurance_pa: 200e6,
            endurance_cycles: 1e6,
            design_cycles: 1e6,
            mean_stress: WireMeanStressCorrection::Goodman,
            sn_curve: Vec::new(),
            scatter: None,
            notch_material: None,
            constant: None,
            surface: None,
        }
    }

    fn unit_tet_field() -> WireVolumeField {
        WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 1.0]],
            displacements_m: vec![[0.0; 3], [1e-6, 0.0, 0.0], [0.0, 2e-6, 0.0], [0.0, 0.0, 3e-6], [1e-6; 3]],
            tet_corners: vec![[0, 1, 2, 3], [1, 2, 3, 4]],
            fields: vec![
                WireVolumeScalar { name: FIELD_VON_MISES_AVG.into(), values: vec![1e6, 2e6, 3e6, 4e6, 5e6] },
                WireVolumeScalar { name: FIELD_FATIGUE_LOG_LIFE.into(), values: vec![9.0, 7.5, 6.0, 5.0, 4.0] },
            ],
        }
    }

    #[test]
    fn fatigue_config_defaults_and_roundtrips() {
        let cfg: WireFatigueConfig = serde_json::from_str(r#"{"ultimate_pa": 4e8, "endurance_pa": 2e8}"#).unwrap();
        assert_eq!(cfg, WireFatigueConfig { ultimate_pa: 4e8, endurance_pa: 2e8, ..fatigue() });
        assert_eq!(cfg.mean_stress, WireMeanStressCorrection::Goodman);
        for (m, text) in [
            (WireMeanStressCorrection::None, "\"none\""),
            (WireMeanStressCorrection::Goodman, "\"goodman\""),
            (WireMeanStressCorrection::Gerber, "\"gerber\""),
            (WireMeanStressCorrection::Soderberg, "\"soderberg\""),
            (WireMeanStressCorrection::SmithWatsonTopper, "\"smith_watson_topper\""),
        ] {
            assert_eq!(serde_json::to_string(&m).unwrap(), text);
            assert_eq!(serde_json::from_str::<WireMeanStressCorrection>(text).unwrap(), m);
        }
        let mut gerber = fatigue();
        gerber.mean_stress = WireMeanStressCorrection::Gerber;
        gerber.load_ratio = 0.1;
        let back: WireFatigueConfig = serde_json::from_str(&serde_json::to_string(&gerber).unwrap()).unwrap();
        assert_eq!(back, gerber);
        // A study saved before measured curves, scatter and notch materials existed reads and writes as it did.
        let text = serde_json::to_string(&back).unwrap();
        assert!(!["sn_curve", "scatter", "notch_material"].iter().any(|key| text.contains(key)), "{text}");
        let curve = vec![WireSnPoint { cycles: 1e4, amplitude_pa: 300e6 }, WireSnPoint { cycles: 1e6, amplitude_pa: 210e6 }];
        let scatter = Some(WireFatigueScatter { log_life_sd: 0.2, survival_percent: 97.7, tests: None });
        let measured = WireFatigueConfig { sn_curve: curve, scatter, notch_material: Some(WireNotchMaterial::AluminiumHeatTreated), ..fatigue() };
        assert!(serde_json::to_string(&measured).unwrap().ends_with(r#""notch_material":"aluminium_heat_treated"}"#));
        assert_eq!(serde_json::from_str::<WireFatigueConfig>(&serde_json::to_string(&measured).unwrap()).unwrap(), measured);
        assert!(serde_json::from_str::<WireMeanStressCorrection>("\"walker\"").is_err());
        assert!(serde_json::from_str::<WireFatigueConfig>(r#"{"ultimate_pa": 4e8}"#).is_err(), "Se is required");

        let summary = WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: WireMeanStressCorrection::Soderberg,
            min_life_cycles: 2.5e5,
            max_damage: 4.0,
            min_fatigue_sf: 0.8,
            design_cycles: 1e6,
            infinite_life: false,
            life_beyond_cycles: Some(5e8),
            endurance_safety_factor: Some(0.8),
            body_results: Vec::new(),
            governing: Some(WireFatigueGoverning {
                position_m: [0.01, 0.0, 0.002],
                amplitude_pa: 75e6,
                mean_pa: 60e6,
                mean_trace_pa: -20e6,
                equivalent_pa: 90e6,
                life_at_110_percent_cycles: 41_000.0,
                unaveraged_life_cycles: Some(70_000.0),
                yield_relaxed_life_cycles: None,
            }),
            median_life_cycles: Some(9e5),
            notch_estimate: Some(WireFatigueNotchEstimate {
                life_cycles: 4e5,
                safety_factor: 0.9,
                position_m: [0.01, 0.0, 0.002],
                stress_factor: 0.93,
                notch_radius_m: Some(1e-3),
            }),
        };
        let back: WireFatigueSummary = serde_json::from_str(&serde_json::to_string(&summary).unwrap()).unwrap();
        assert_eq!(back, summary);
    }

    #[test]
    fn shell_section_roundtrips_and_omits_empty_faces() {
        let shell: WireShellSection = serde_json::from_str(r#"{"thickness_m": 0.002}"#).unwrap();
        assert_eq!(shell, WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        assert_eq!(serde_json::to_value(&shell).unwrap(), serde_json::json!({"thickness_m": 0.002, "offset": 0.0}));
        let picked = WireShellSection { face_names: vec!["F1".into(), "F2".into()], thickness_m: 0.0015, offset: -0.5 };
        let back: WireShellSection = serde_json::from_str(&serde_json::to_string(&picked).unwrap()).unwrap();
        assert_eq!(back, picked);
    }

    #[test]
    fn absent_fatigue_and_shell_keep_older_json_unchanged() {
        let study = bare_study();
        assert!(study.fatigue.is_none() && study.shell.is_none());
        let text = serde_json::to_value(&study).unwrap();
        assert!(text.get("fatigue").is_none() && text.get("shell").is_none());

        let mut with = study.clone();
        with.fatigue = Some(fatigue());
        with.shell = Some(WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let back: FeaStudy = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back, with);

        let body: FeaStudyBody = serde_json::from_value(serde_json::json!({"key": {"definition": "Plate"}})).unwrap();
        assert!(body.shell.is_none());
        assert!(serde_json::to_value(&body).unwrap().get("shell").is_none());

        let summary: WireResultSummary = serde_json::from_value(serde_json::json!({
            "protocol_version": 2, "job_id": "j", "study_id": "s", "node_count": 1, "element_count": 1, "dof_count": 3,
            "equation_count": 3, "factor_entries": 9, "mesh_volume_m3": 1.0, "cad_volume_error_rel": null,
            "min_scaled_jacobian": 1.0, "straightened_edges": 0, "unsnapped_vertices": 0, "max_displacement_m": 0.0,
            "max_von_mises_pa": 0.0, "min_safety_factor": null, "applied_force_n": [0.0, 0.0, 0.0],
            "reaction_force_n": [0.0, 0.0, 0.0], "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0,
            "mesh_elapsed_ms": 0, "solve_elapsed_ms": 0, "warnings": []
        }))
        .unwrap();
        assert!(summary.fatigue.is_none() && summary.volume_field_file.is_none());
        let text = serde_json::to_value(&summary).unwrap();
        assert!(text.get("fatigue").is_none() && text.get("volume_field_file").is_none());
    }

    #[test]
    fn fatigue_rekeys_only_the_solve_and_shell_rekeys_the_mesh() {
        let base = bare_study();
        let keys = compute_staleness_keys("geo", &base, "fp");

        let mut fat = base.clone();
        fat.fatigue = Some(fatigue());
        let fk = compute_staleness_keys("geo", &fat, "fp");
        assert_eq!((&fk.geometry_hash, &fk.mesh_hash, &fk.stiffness_hash), (&keys.geometry_hash, &keys.mesh_hash, &keys.stiffness_hash));
        assert_ne!(fk.solve_hash, keys.solve_hash, "fatigue settings re-solve");
        let mut gerber = fat.clone();
        if let Some(f) = gerber.fatigue.as_mut() {
            f.mean_stress = WireMeanStressCorrection::Gerber;
        }
        assert_ne!(compute_staleness_keys("geo", &gerber, "fp").solve_hash, fk.solve_hash);

        let mut shell = base.clone();
        shell.shell = Some(WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let sk = compute_staleness_keys("geo", &shell, "fp");
        assert_eq!(sk.geometry_hash, keys.geometry_hash);
        assert_ne!(sk.mesh_hash, keys.mesh_hash, "a shell remeshes");
        assert_ne!(sk.stiffness_hash, keys.stiffness_hash);
        assert_ne!(sk.solve_hash, keys.solve_hash);
        let mut thicker = shell.clone();
        if let Some(s) = thicker.shell.as_mut() {
            s.thickness_m = 0.003;
        }
        assert_ne!(compute_staleness_keys("geo", &thicker, "fp").mesh_hash, sk.mesh_hash);

        // Clearing both returns the exact Phase 4 keys.
        let mut cleared = shell;
        cleared.shell = None;
        assert_eq!(compute_staleness_keys("geo", &cleared, "fp"), keys);

        // Multi-body: a body's shell re-keys the mesh; none keeps the old multi-body keys.
        let mut multi = base;
        multi.bodies = vec![
            serde_json::from_value(serde_json::json!({"key": {"definition": "A"}})).unwrap(),
            serde_json::from_value(serde_json::json!({"key": {"definition": "B"}})).unwrap(),
        ];
        let hashes = vec!["ga".to_owned(), "gb".to_owned()];
        let mats = vec![multi.material.clone(), multi.material.clone()];
        let mk = compute_multibody_staleness_keys(&hashes, &mats, &multi, "fp");
        let mut shelled = multi.clone();
        shelled.bodies[1].shell = Some(WireShellSection { face_names: vec!["F1".into()], thickness_m: 0.001, offset: 0.5 });
        let msk = compute_multibody_staleness_keys(&hashes, &mats, &shelled, "fp");
        assert_eq!(msk.geometry_hash, mk.geometry_hash);
        assert_ne!(msk.mesh_hash, mk.mesh_hash);
        let mut mfat = multi.clone();
        mfat.fatigue = Some(fatigue());
        let mfk = compute_multibody_staleness_keys(&hashes, &mats, &mfat, "fp");
        assert_eq!((&mfk.mesh_hash, &mfk.stiffness_hash), (&mk.mesh_hash, &mk.stiffness_hash));
        assert_ne!(mfk.solve_hash, mk.solve_hash);
    }

    #[test]
    fn volume_field_roundtrips_exactly() {
        let vf = unit_tet_field();
        let bytes = vf.to_bytes().unwrap();
        assert_eq!(&bytes[0..4], b"FXVF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), VOLUME_FIELD_VERSION);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 5);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 2);
        let name_len = FIELD_VON_MISES_AVG.len() + FIELD_FATIGUE_LOG_LIFE.len();
        assert_eq!(bytes.len(), 20 + 5 * 24 + 2 * 16 + 2 * (4 + 5 * 4) + name_len);
        let back = WireVolumeField::from_bytes(&bytes).unwrap();
        assert_eq!(back, vf);
        assert_eq!(back.to_bytes().unwrap(), bytes, "re-encoding must be byte-identical");
        assert_eq!(back.field(FIELD_FATIGUE_LOG_LIFE).map(|f| f.values[2]), Some(6.0));
        assert!(back.field("nope").is_none());
        let empty = WireVolumeField::default();
        assert_eq!(WireVolumeField::from_bytes(&empty.to_bytes().unwrap()).unwrap(), empty);
    }

    #[test]
    fn volume_field_refuses_hostile_bytes() {
        let bytes = unit_tet_field().to_bytes().unwrap();
        // Every truncation is refused, never a panic.
        for cut in 0..bytes.len() {
            assert!(WireVolumeField::from_bytes(&bytes[..cut]).is_err(), "truncated at {cut}");
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(WireVolumeField::from_bytes(&trailing).unwrap_err().contains("trailing"));
        let mut magic = bytes.clone();
        magic[0..4].copy_from_slice(b"FXSF");
        assert!(WireVolumeField::from_bytes(&magic).unwrap_err().contains("magic"));
        let mut version = bytes.clone();
        version[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(WireVolumeField::from_bytes(&version).unwrap_err().contains("expected 1"));
        // A corner index past the nodes (first corner of the first tetrahedron).
        let tet0 = 20 + 5 * 24;
        let mut bad_index = bytes.clone();
        bad_index[tet0..tet0 + 4].copy_from_slice(&5u32.to_le_bytes());
        assert!(WireVolumeField::from_bytes(&bad_index).unwrap_err().contains("out of bounds"));
        // Counts past the caps are refused before any allocation.
        for (at, n) in [(8, MAX_VOLUME_NODES + 1), (12, MAX_VOLUME_TETS + 1), (16, MAX_SURFACE_FIELDS + 1), (8, u32::MAX as usize)] {
            let mut huge = bytes.clone();
            huge[at..at + 4].copy_from_slice(&(n as u32).to_le_bytes());
            let err = WireVolumeField::from_bytes(&huge).unwrap_err();
            assert!(err.starts_with("volume field"), "{err}");
        }
        // A field with a bogus name length past the buffer is refused cleanly.
        let field0 = tet0 + 2 * 16;
        let mut bad_name = bytes.clone();
        bad_name[field0..field0 + 4].copy_from_slice(&999u32.to_le_bytes());
        assert!(WireVolumeField::from_bytes(&bad_name).is_err());
        // Encoding refuses what decoding would.
        let mut vf = unit_tet_field();
        vf.tet_corners.push([0, 1, 2, 9]);
        assert!(vf.to_bytes().is_err());
        let mut vf = unit_tet_field();
        vf.displacements_m.pop();
        assert!(vf.to_bytes().is_err());
        let mut vf = unit_tet_field();
        vf.fields[0].values.pop();
        assert!(vf.to_bytes().is_err());
        let vf = WireVolumeField { positions_m: vec![[0.0; 3]; MAX_VOLUME_NODES + 1], ..WireVolumeField::default() };
        assert!(vf.to_bytes().is_err());
    }
}

#[cfg(test)]
mod phase5d_tests {
    use super::*;

    fn bare_study() -> FeaStudy {
        serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "body": "Body1",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "yield_pa": 250e6},
            "constraints": [{"kind": "fixed", "name": "Wall", "face_names": ["F1"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F2"], "force_n": [0.0, -1000.0, 0.0]}]
        }))
        .unwrap()
    }

    fn summary_json() -> serde_json::Value {
        serde_json::json!({"protocol_version": 2, "job_id": "j", "study_id": "s", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 1e-6, "cad_volume_error_rel": null,
            "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0, "max_displacement_m": 2e-5,
            "max_von_mises_pa": 3e7, "min_safety_factor": 8.3, "applied_force_n": [0.0, 0.0, 0.0], "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1, "warnings": []})
    }

    fn topo_summary() -> WireTopologySummary {
        WireTopologySummary {
            volume_fraction_target: 0.4,
            volume_fraction_achieved: 0.401,
            penalty: 3.0,
            filter_radius_m: 0.0018,
            compliance_initial_j: 2.0,
            compliance_final_j: 0.8,
            iterations: 18,
            converged: true,
            compliance_history_j: vec![2.0, 1.4, 1.0, 0.8],
            grey_measure: Some(0.04),
            projection_beta: Some(64.0),
            compliance_solid_j: Some(0.41),
            final_shape: Some(WireTopologyShape { compliance_j: 0.82, max_displacement_m: 1.5e-4, volume_fraction: 0.4 }),
        }
    }

    #[test]
    fn topology_analysis_defaults_and_roundtrips() {
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind": "topology_opt"}"#).unwrap();
        assert_eq!(
            bare,
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.40,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0
            }
        );
        assert_eq!(bare, WireAnalysisType::topology_default());
        assert!(bare.is_topology() && bare.uses_structural() && !bare.is_static() && !bare.uses_thermal());
        let custom = WireAnalysisType::TopologyOpt {
            volume_fraction: 0.3,
            penalty: 4.0,
            filter_radius_m: 0.002,
            max_iterations: 60,
            preserve_bc_regions: true,
            symmetry_plane: None,
            crisp_edges: true,
            min_member_thickness_m: 0.0,
        };
        let text = serde_json::to_value(&custom).unwrap();
        assert_eq!(
            text,
            serde_json::json!({"kind": "topology_opt", "volume_fraction": 0.3, "penalty": 4.0, "filter_radius_m": 0.002, "max_iterations": 60})
        );
        assert_eq!(serde_json::from_value::<WireAnalysisType>(text).unwrap(), custom);
        assert!(!WireAnalysisType::Static.is_topology());
        assert_eq!(FIELD_DENSITY, "density");
    }

    #[test]
    fn topology_summary_roundtrips_and_is_optional_on_the_result() {
        let plain: WireResultSummary = serde_json::from_value(summary_json()).unwrap();
        assert_eq!(plain.topology, None);
        assert!(serde_json::to_value(&plain).unwrap().get("topology").is_none(), "absent topology must not be written");

        let with = WireResultSummary { topology: Some(topo_summary()), ..plain };
        let text = serde_json::to_string(&with).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), with);

        let no_history = WireTopologySummary { compliance_history_j: Vec::new(), ..topo_summary() };
        let value = serde_json::to_value(&no_history).unwrap();
        assert!(value.get("compliance_history_j").is_none());
        assert_eq!(serde_json::from_value::<WireTopologySummary>(value).unwrap(), no_history);

        let gain = topo_summary().stiffness_gain_pct().unwrap();
        assert!((gain - 150.0).abs() < 1e-9, "{gain}");
        assert_eq!(WireTopologySummary { compliance_final_j: 0.0, ..topo_summary() }.stiffness_gain_pct(), None);
        assert_eq!(WireTopologySummary { compliance_initial_j: f64::NAN, ..topo_summary() }.stiffness_gain_pct(), None);
    }

    #[test]
    fn topology_bc_and_symmetry_options_roundtrip_omit_defaults_and_rehash_only_the_solve() {
        // Defaults are left out, so a Phase 5D study writes (and hashes) exactly as before.
        let default_text = serde_json::to_string(&WireAnalysisType::topology_default()).unwrap();
        assert_eq!(default_text, r#"{"kind":"topology_opt","volume_fraction":0.4,"penalty":3.0,"filter_radius_m":0.0,"max_iterations":100}"#);
        let old: WireAnalysisType =
            serde_json::from_str(r#"{"kind":"topology_opt","volume_fraction":0.4,"penalty":3.0,"filter_radius_m":0.0,"max_iterations":100}"#)
                .unwrap();
        assert_eq!(old, WireAnalysisType::topology_default());
        let explicit: WireAnalysisType = serde_json::from_str(r#"{"kind":"topology_opt","preserve_bc_regions":true,"symmetry_plane":null}"#).unwrap();
        assert_eq!(explicit, WireAnalysisType::topology_default());

        let custom = WireAnalysisType::TopologyOpt {
            volume_fraction: 0.4,
            penalty: 3.0,
            filter_radius_m: 0.0,
            max_iterations: 100,
            preserve_bc_regions: false,
            symmetry_plane: Some(WireSymmetryAxis::Y),
            crisp_edges: true,
            min_member_thickness_m: 0.0,
        };
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!((value["preserve_bc_regions"].clone(), value["symmetry_plane"].clone()), (serde_json::json!(false), serde_json::json!("y")));
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), custom);
        for (axis, text) in [(WireSymmetryAxis::X, "\"x\""), (WireSymmetryAxis::Y, "\"y\""), (WireSymmetryAxis::Z, "\"z\"")] {
            assert_eq!(serde_json::to_string(&axis).unwrap(), text);
            assert_eq!(serde_json::from_str::<WireSymmetryAxis>(text).unwrap(), axis);
        }
        for bad in ["\"X\"", "\"w\"", "0", "null"] {
            assert!(serde_json::from_str::<WireSymmetryAxis>(bad).is_err(), "{bad}");
        }

        let fp = "fp";
        let mut study = bare_study();
        study.analysis = WireAnalysisType::topology_default();
        let base = compute_staleness_keys("geo", &study, fp);
        let mut seen = vec![base.solve_hash.clone()];
        for (preserve, plane) in
            [(false, None), (true, Some(WireSymmetryAxis::X)), (true, Some(WireSymmetryAxis::Z)), (false, Some(WireSymmetryAxis::Z))]
        {
            let mut st = study.clone();
            st.analysis = WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 100,
                preserve_bc_regions: preserve,
                symmetry_plane: plane,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            };
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&k.geometry_hash, &k.mesh_hash, &k.stiffness_hash), (&base.geometry_hash, &base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&k.solve_hash), "({preserve}, {plane:?}) must re-solve");
            seen.push(k.solve_hash);
        }
    }

    /// Crisp edges and the minimum member thickness: their defaults stay out of the wire (so
    /// older studies write and hash as before), a study saved before them parses with crisp
    /// edges on and no minimum, a changed value re-solves, and an older summary without the
    /// grey measure or projection sharpness still parses.
    #[test]
    fn topology_crisp_edges_and_min_thickness_default_omit_and_rehash_only_the_solve() {
        let old: WireAnalysisType = serde_json::from_str(
            r#"{"kind":"topology_opt","volume_fraction":0.45,"penalty":3.0,"filter_radius_m":0.0,"max_iterations":20,"preserve_bc_regions":false}"#,
        )
        .unwrap();
        let WireAnalysisType::TopologyOpt { crisp_edges, min_member_thickness_m, preserve_bc_regions, .. } = old else { panic!("{old:?}") };
        assert!(crisp_edges && !preserve_bc_regions);
        assert_eq!(min_member_thickness_m, 0.0);
        let text = serde_json::to_string(&WireAnalysisType::topology_default()).unwrap();
        assert!(!text.contains("crisp_edges") && !text.contains("min_member_thickness_m"), "{text}");

        let custom = WireAnalysisType::TopologyOpt {
            volume_fraction: 0.4,
            penalty: 3.0,
            filter_radius_m: 0.0,
            max_iterations: 100,
            preserve_bc_regions: true,
            symmetry_plane: None,
            crisp_edges: false,
            min_member_thickness_m: 0.004,
        };
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!((value["crisp_edges"].clone(), value["min_member_thickness_m"].clone()), (serde_json::json!(false), serde_json::json!(0.004)));
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), custom);

        let fp = "fp";
        let mut study = bare_study();
        study.analysis = WireAnalysisType::topology_default();
        let base = compute_staleness_keys("geo", &study, fp);
        let mut seen = vec![base.solve_hash.clone()];
        for (crisp_edges, min_member_thickness_m) in [(false, 0.0), (true, 0.003), (false, 0.003)] {
            let mut st = study.clone();
            st.analysis = WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges,
                min_member_thickness_m,
            };
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&k.geometry_hash, &k.mesh_hash, &k.stiffness_hash), (&base.geometry_hash, &base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&k.solve_hash), "({crisp_edges}, {min_member_thickness_m}) must re-solve");
            seen.push(k.solve_hash);
        }

        let mut older = serde_json::to_value(topo_summary()).unwrap();
        for key in ["grey_measure", "projection_beta", "compliance_solid_j", "final_shape"] {
            assert!(older.as_object_mut().unwrap().remove(key).is_some(), "{key} is written when known");
        }
        let parsed: WireTopologySummary = serde_json::from_value(older).unwrap();
        assert_eq!((parsed.grey_measure, parsed.projection_beta), (None, None));
        assert_eq!((parsed.compliance_solid_j, &parsed.final_shape, parsed.shape_stiffness_ratio()), (None, &None, None));
        assert_eq!(topo_summary().shape_stiffness_ratio(), Some(0.5));
        assert_eq!(FIELD_DENSITY_FILTERED, "density_filtered");
        assert_eq!(TOPOLOGY_PROJECTION_ETA, 0.5);
    }

    #[test]
    fn cfd_inlet_and_outlet_faces_roundtrip_omit_empty_lists_and_rehash_only_the_solve() {
        let default_text = serde_json::to_value(WireAnalysisType::cfd_default()).unwrap();
        assert!(default_text.get("inlet_faces").is_none() && default_text.get("outlet_faces").is_none());
        let old: WireAnalysisType = serde_json::from_str(r#"{"kind":"cfd_flow","mode":"internal"}"#).unwrap();
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &old else { panic!("{old:?}") };
        assert!(inlet_faces.is_empty() && outlet_faces.is_empty());

        let mut ported = WireAnalysisType::cfd_default();
        if let WireAnalysisType::CfdFlow { mode, inlet_faces, outlet_faces, .. } = &mut ported {
            *mode = WireFlowMode::Internal;
            *inlet_faces = vec!["F1:-x".into()];
            *outlet_faces = vec!["F2:+x".into(), "F7:side".into()];
        }
        let value = serde_json::to_value(&ported).unwrap();
        assert_eq!(value["inlet_faces"], serde_json::json!(["F1:-x"]));
        assert_eq!(value["outlet_faces"], serde_json::json!(["F2:+x", "F7:side"]));
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), ported);

        let fp = "fp";
        let mut study = bare_study();
        study.analysis = WireAnalysisType::cfd_default();
        if let WireAnalysisType::CfdFlow { mode, .. } = &mut study.analysis {
            *mode = WireFlowMode::Internal;
        }
        let base = compute_staleness_keys("geo", &study, fp);
        // Empty lists hash exactly as the Phase 5A analysis did.
        let expected = hash_stage("solve", &base.stiffness_hash, &(PROTOCOL_VERSION, fp, &study.loads, &study.analysis));
        assert_eq!(base.solve_hash, expected);
        let mut seen = vec![base.solve_hash.clone()];
        for (inlets, outlets) in [(vec!["F1"], vec![]), (vec![], vec!["F2"]), (vec!["F1"], vec!["F2"]), (vec!["F1"], vec!["F2", "F3"])] {
            let mut st = study.clone();
            if let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &mut st.analysis {
                *inlet_faces = inlets.iter().map(|s| (*s).to_owned()).collect();
                *outlet_faces = outlets.iter().map(|s| (*s).to_owned()).collect();
            }
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&k.mesh_hash, &k.stiffness_hash), (&base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&k.solve_hash), "{inlets:?} / {outlets:?} must re-solve");
            seen.push(k.solve_hash);
        }
    }

    #[test]
    fn topology_parameters_invalidate_only_the_solve_hash() {
        let fp = "fp";
        let study = bare_study();
        let base = compute_staleness_keys("geo", &study, fp);
        // The static key keeps its Phase 2 formula.
        let expected = hash_stage("solve", &base.stiffness_hash, &(PROTOCOL_VERSION, fp, &study.loads));
        assert_eq!(base.solve_hash, expected);

        let mut topo = study.clone();
        topo.analysis = WireAnalysisType::topology_default();
        let k = compute_staleness_keys("geo", &topo, fp);
        assert_eq!((&k.geometry_hash, &k.mesh_hash, &k.stiffness_hash), (&base.geometry_hash, &base.mesh_hash, &base.stiffness_hash));
        assert_ne!(k.solve_hash, base.solve_hash, "static vs topology must not share a cache");

        let variants = [
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.3,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            },
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 2.0,
                filter_radius_m: 0.0,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            },
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 3.0,
                filter_radius_m: 0.003,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            },
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.4,
                penalty: 3.0,
                filter_radius_m: 0.0,
                max_iterations: 40,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            },
        ];
        let mut seen = vec![k.solve_hash.clone()];
        for analysis in variants {
            let mut st = study.clone();
            st.analysis = analysis;
            let kv = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&kv.mesh_hash, &kv.stiffness_hash), (&base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&kv.solve_hash), "every topology setting must re-solve");
            seen.push(kv.solve_hash);
        }

        // The modal key is untouched by the new variant.
        let mut modal = study;
        modal.analysis = WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        let km = compute_staleness_keys("geo", &modal, fp);
        assert_eq!(km.solve_hash, hash_stage("solve", &base.stiffness_hash, &(PROTOCOL_VERSION, fp, &modal.loads, &modal.analysis)));
    }

    #[test]
    fn optimize_report_roundtrips_with_snake_case_objectives() {
        assert_eq!(OptimizeObjective::default(), OptimizeObjective::MinimizeMass);
        let names: Vec<serde_json::Value> = OptimizeObjective::ALL.iter().map(|o| serde_json::to_value(o).unwrap()).collect();
        assert_eq!(
            names,
            vec![
                serde_json::json!("minimize_mass"),
                serde_json::json!("minimize_displacement"),
                serde_json::json!("minimize_stress"),
                serde_json::json!("maximize_first_frequency")
            ]
        );
        assert!(OptimizeObjective::MaximizeFirstFrequency.maximizes() && !OptimizeObjective::MinimizeMass.maximizes());

        let constraints: OptimizeConstraints = serde_json::from_str("{}").unwrap();
        assert!(constraints.is_empty());
        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..OptimizeConstraints::default() };
        assert!(!constraints.is_empty());

        let mut good = OptimizePoint::new(1, vec![6.5], vec!["6.5 mm".into()]);
        good.mass_kg = Some(0.05);
        good.modeled_mass_kg = Some(0.01);
        good.min_safety_factor = Some(2.1);
        good.safety_assessment = Some(SafetyAssessment {
            status: SafetyStatus::Diagnostic,
            reason: "Assumed structural steel".into(),
            diagnostic_safety_factor: good.min_safety_factor,
        });
        good.objective_value = Some(0.05);
        good.feasible = true;
        good.warnings = vec!["Assumed structural steel".into()];
        good.provisional_feasibility = true;
        assert_eq!(OptimizeObjective::MinimizeMass.metric(&good), Some(0.05));
        assert_eq!(OptimizeObjective::MaximizeFirstFrequency.metric(&good), None);
        let failed = OptimizePoint::failed(0, vec![1.0], vec!["1 mm".into()], "rebuild failed");
        assert!(!failed.feasible && failed.error.is_some());
        let report = OptimizeReport {
            study_id: "bar".into(),
            study_name: "Bar".into(),
            variables: vec![OptimizeVariable { name: "width".into(), min: 2.0, max: 20.0, initial: Some(10.0) }],
            units: vec!["mm".into()],
            objective: OptimizeObjective::MinimizeMass,
            constraints,
            evaluations: vec![failed, good],
            best_index: Some(1),
            converged: true,
            initial_objective: None,
            best_objective: Some(0.05),
            warnings: vec!["Assumed structural steel".into()],
            provisional_feasibility: true,
            valid_evaluations: 1,
            termination_reason: Some("converged".into()),
        };
        let text = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<OptimizeReport>(&text).unwrap(), report);
        assert_eq!(report.best().map(|p| p.iteration), Some(1));
        assert_eq!(OptimizeReport { best_index: Some(9), ..report.clone() }.best(), None);
        assert_eq!(OptimizeReport { best_index: None, ..report.clone() }.best(), None);

        // Older OptimizeReport JSON without B6/B7/C3 metadata still parses cleanly.
        let mut legacy_val = serde_json::to_value(&report).unwrap();
        let obj = legacy_val.as_object_mut().unwrap();
        for key in ["warnings", "provisional_feasibility", "valid_evaluations", "termination_reason"] {
            obj.remove(key);
        }
        let legacy: OptimizeReport = serde_json::from_value(legacy_val).unwrap();
        assert!(legacy.warnings.is_empty());
        assert!(!legacy.provisional_feasibility);
        assert_eq!(legacy.valid_evaluations, 0);
        assert_eq!(legacy.termination_reason, None);

        let bare: OptimizePoint =
            serde_json::from_str(r#"{"iteration": 0, "values": [], "expressions": [], "feasible": false, "penalty": 0.0}"#).unwrap();
        assert_eq!(bare, OptimizePoint::new(0, Vec::new(), Vec::new()));
        const { assert!(MAX_OPTIMIZE_VARS == 4 && MAX_OPTIMIZE_EVALS == 60 && DEFAULT_OPTIMIZE_EVALS == 24) };
    }
}

#[cfg(test)]
mod phase5b_tests {
    use super::*;

    fn bare_study() -> FeaStudy {
        serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "body": "Body1",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "constraints": [{"kind": "fixed", "name": "Wall", "face_names": ["F1"]}],
            "loads": [
                {"kind": "force_on_faces", "name": "Bolt", "face_names": ["F2"], "force_n": [0.0, 0.0, -5000.0]},
                {"kind": "force_on_faces", "name": "Service", "face_names": ["F3"], "force_n": [0.0, -1000.0, 0.0]}
            ]
        }))
        .unwrap()
    }

    fn summary_json() -> serde_json::Value {
        serde_json::json!({"protocol_version": 2, "job_id": "j", "study_id": "s", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 1e-6, "cad_volume_error_rel": null,
            "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0, "max_displacement_m": 2e-5,
            "max_von_mises_pa": 3e7, "min_safety_factor": 8.3, "applied_force_n": [0.0, 0.0, 0.0], "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1, "warnings": []})
    }

    fn drop_summary() -> WireDropSummary {
        let point = |t: f64, s: f64| WireDropHistoryPoint {
            time_s: t,
            max_displacement_m: 1e-5,
            max_von_mises_pa: s,
            kinetic_energy_j: 1.0,
            internal_energy_j: 0.1,
            contact_force_n: 50.0,
        };
        WireDropSummary {
            impact_velocity_m_s: 4.43,
            duration_s: 0.002,
            increments: 1200,
            min_dt_s: 1.6e-6,
            peak_von_mises_pa: 180e6,
            peak_displacement_m: 4e-5,
            peak_contact_force_n: 3200.0,
            peak_deceleration_g: 410.0,
            energy_balance_rel: 0.012,
            history: vec![point(0.0, 0.0), point(0.001, 180e6), point(0.002, 40e6)],
            launch_speed_m_s: Some(4.43),
            observed_impact_speed_m_s: Some(4.43),
            floor_contact_detected: true,
        }
    }

    fn psd_summary() -> WirePsdSummary {
        WirePsdSummary {
            direction: [0.0, 0.0, 1.0],
            modes_used: 3,
            input_rms_g: 6.06,
            max_disp_1sigma_m: 1e-5,
            max_disp_3sigma_m: 3e-5,
            max_von_mises_1sigma_pa: 20e6,
            max_von_mises_3sigma_pa: 60e6,
            modal_frequencies_hz: vec![120.0, 480.0, 910.0],
            modal_rms: vec![1e-5, 2e-6, 4e-7],
        }
    }

    #[test]
    fn drop_test_defaults_and_roundtrips() {
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind": "drop_test"}"#).unwrap();
        // No `velocity_mode` parses as none given; it resolves to the default's explicit mode.
        assert_eq!(bare.with_resolved_drop_velocity_mode(), WireAnalysisType::drop_test_default());
        let WireAnalysisType::DropTest {
            drop_height_m,
            initial_velocity_m_s,
            velocity_mode,
            floor_normal,
            floor_offset_m,
            floor_friction,
            duration_s,
            frames,
            dt_scale,
            nonlinear_geometry,
        } = bare.clone()
        else {
            panic!("parsed a drop test")
        };
        assert_eq!((drop_height_m, initial_velocity_m_s, velocity_mode, floor_normal), (1.0, [0.0; 3], None, [0.0, 0.0, 1.0]));
        assert_eq!((floor_offset_m, floor_friction, duration_s, frames, dt_scale, nonlinear_geometry), (0.0005, 0.2, 0.002, 20, 0.85, true));
        assert!(bare.is_drop_test() && bare.uses_structural() && !bare.uses_thermal() && !bare.is_static() && !bare.is_random_vibration());

        let custom = WireAnalysisType::DropTest {
            drop_height_m: 0.5,
            initial_velocity_m_s: [0.0, 1.0, 0.0],
            velocity_mode: Some(WireDropVelocityMode::ReplaceDropHeight),
            floor_normal: [0.0, 1.0, 0.0],
            floor_offset_m: 0.001,
            floor_friction: 0.4,
            duration_s: 0.004,
            frames: 30,
            dt_scale: 0.7,
            nonlinear_geometry: false,
        };
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!(value["kind"], "drop_test");
        assert_eq!(value["velocity_mode"], "replace_drop_height");
        assert_eq!(value["floor_normal"], serde_json::json!([0.0, 1.0, 0.0]));
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), custom);
    }

    #[test]
    fn drop_velocity_mode_resolves_old_studies_by_the_older_rule() {
        let (add, replace) = (WireDropVelocityMode::AddToDropHeight, WireDropVelocityMode::ReplaceDropHeight);
        // No mode: a non-zero initial velocity replaces the drop height (as before the field
        // existed); a zero one adds (the fall alone). A given mode is always honoured.
        assert_eq!(WireDropVelocityMode::resolve(None, [0.0, 0.0, -2.0]), replace);
        assert_eq!(WireDropVelocityMode::resolve(None, [0.5, 0.0, 0.0]), replace);
        assert_eq!(WireDropVelocityMode::resolve(None, [0.0; 3]), add);
        for v in [[0.0; 3], [0.0, 0.0, -2.0]] {
            assert_eq!(WireDropVelocityMode::resolve(Some(add), v), add);
            assert_eq!(WireDropVelocityMode::resolve(Some(replace), v), replace);
        }
        assert_eq!(WireAnalysisType::Static.drop_velocity_mode(), None);

        // A drop study saved before `velocity_mode` existed still parses, keeps its meaning and
        // writes back without the field until it is resolved.
        let old_json = r#"{"kind": "drop_test", "drop_height_m": 0.203943, "initial_velocity_m_s": [0.0, 0.0, -2.0]}"#;
        let mut old: WireAnalysisType = serde_json::from_str(old_json).unwrap();
        assert!(matches!(old, WireAnalysisType::DropTest { velocity_mode: None, .. }));
        assert_eq!(old.drop_velocity_mode(), Some(replace));
        assert!(serde_json::to_value(&old).unwrap().get("velocity_mode").is_none());
        assert_eq!(serde_json::from_value::<WireAnalysisType>(serde_json::to_value(&old).unwrap()).unwrap(), old);
        let warning = old.legacy_drop_velocity_warning("cube-drop").unwrap();
        assert!(warning.contains("`cube-drop`") && warning.contains("add_to_drop_height"), "{warning}");

        // Resolving stores the explicit mode once and reports the older rule only that time.
        assert_eq!(old.resolve_drop_velocity_mode("cube-drop"), Some(warning));
        assert!(matches!(old, WireAnalysisType::DropTest { velocity_mode: Some(WireDropVelocityMode::ReplaceDropHeight), .. }));
        assert_eq!(serde_json::to_value(&old).unwrap()["velocity_mode"], "replace_drop_height");
        assert_eq!(old.resolve_drop_velocity_mode("cube-drop"), None);
        assert_eq!(old.legacy_drop_velocity_warning("cube-drop"), None);

        // A study without a velocity resolves to add, silently; explicit modes are kept.
        let mut still: WireAnalysisType = serde_json::from_str(r#"{"kind": "drop_test"}"#).unwrap();
        assert_eq!(still.resolve_drop_velocity_mode("still"), None);
        assert_eq!(still, WireAnalysisType::drop_test_default());
        let mut explicit: WireAnalysisType =
            serde_json::from_str(r#"{"kind": "drop_test", "initial_velocity_m_s": [0.0, 0.0, -2.0], "velocity_mode": "add_to_drop_height"}"#)
                .unwrap();
        assert_eq!(explicit.legacy_drop_velocity_warning("explicit"), None);
        assert_eq!(explicit.resolve_drop_velocity_mode("explicit"), None);
        assert_eq!(explicit.drop_velocity_mode(), Some(add));
        let mut modal = WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        assert_eq!(modal.resolve_drop_velocity_mode("m"), None);
        assert_eq!(modal, WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None });
    }

    #[test]
    fn random_vibration_defaults_and_roundtrips() {
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind": "random_vibration"}"#).unwrap();
        assert_eq!(bare, WireAnalysisType::random_vibration_default(Vec::new()));
        assert_eq!(
            bare,
            WireAnalysisType::RandomVibration {
                direction: [0.0, 0.0, 1.0],
                damping_ratio: 0.02,
                psd_table: Vec::new(),
                log_log: true,
                max_modes: 15
            }
        );
        assert!(bare.is_random_vibration() && bare.uses_structural() && !bare.is_modal() && !bare.is_drop_test());

        let custom = WireAnalysisType::RandomVibration {
            direction: [1.0, 0.0, 0.0],
            damping_ratio: 0.05,
            psd_table: vec![[20.0, 0.01], [2000.0, 0.01]],
            log_log: false,
            max_modes: 30,
        };
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"kind": "random_vibration", "direction": [1.0, 0.0, 0.0], "damping_ratio": 0.05,
                "psd_table": [[20.0, 0.01], [2000.0, 0.01]], "log_log": false, "max_modes": 30})
        );
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), custom);
        assert_eq!((PSD_FRAME_1SIGMA, PSD_FRAME_3SIGMA), (0, 1));
    }

    #[test]
    fn arc_length_and_preload_are_left_out_of_phase_4a_json() {
        // A Phase 4A nonlinear study serialises exactly as before.
        let phase4a = WireAnalysisType::nonlinear_default();
        let value = serde_json::to_value(&phase4a).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"kind": "nonlinear_static", "nonlinear_geometry": true, "initial_increment": 0.25,
                "max_increments": 40, "line_search": false})
        );
        let old: WireAnalysisType = serde_json::from_value(value).unwrap();
        assert_eq!(old, phase4a);

        let arc: WireArcLength = serde_json::from_str("{}").unwrap();
        assert_eq!(arc, WireArcLength { spherical: false, max_load_factor: 1.0 });
        assert_eq!(arc, WireArcLength::default());

        let riks = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.1,
            max_increments: 60,
            line_search: false,
            arc_length: Some(WireArcLength { spherical: true, max_load_factor: 2.5 }),
            preload_loads: Vec::new(),
        };
        let value = serde_json::to_value(&riks).unwrap();
        assert_eq!(value["arc_length"], serde_json::json!({"spherical": true, "max_load_factor": 2.5}));
        assert!(value.get("preload_loads").is_none());
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), riks);

        let bolted = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.25,
            max_increments: 40,
            line_search: false,
            arc_length: None,
            preload_loads: vec!["Bolt".into()],
        };
        let value = serde_json::to_value(&bolted).unwrap();
        assert!(value.get("arc_length").is_none());
        assert_eq!(value["preload_loads"], serde_json::json!(["Bolt"]));
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), bolted);
    }

    #[test]
    fn drop_and_psd_summaries_roundtrip_and_are_optional_on_the_result() {
        let plain: WireResultSummary = serde_json::from_value(summary_json()).unwrap();
        assert_eq!((plain.drop_test.as_ref(), plain.psd.as_ref()), (None, None));
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("drop_test").is_none() && value.get("psd").is_none(), "absent blocks must not be written");

        let with = WireResultSummary { drop_test: Some(drop_summary()), psd: Some(psd_summary()), ..plain };
        let text = serde_json::to_string(&with).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), with);

        let no_history = WireDropSummary { history: Vec::new(), ..drop_summary() };
        let value = serde_json::to_value(&no_history).unwrap();
        assert!(value.get("history").is_none());
        assert_eq!(serde_json::from_value::<WireDropSummary>(value).unwrap(), no_history);
        assert_eq!(drop_summary().peak_stress_index(), Some(1));
        assert_eq!(no_history.peak_stress_index(), None);

        let bare_psd = WirePsdSummary { modal_frequencies_hz: Vec::new(), modal_rms: Vec::new(), ..psd_summary() };
        let value = serde_json::to_value(&bare_psd).unwrap();
        assert!(value.get("modal_frequencies_hz").is_none() && value.get("modal_rms").is_none());
        assert_eq!(serde_json::from_value::<WirePsdSummary>(value).unwrap(), bare_psd);
    }

    #[test]
    fn drop_and_psd_invalidate_only_the_solve_hash() {
        let fp = "fp";
        let study = bare_study();
        let base = compute_staleness_keys("geo", &study, fp);
        let mut seen = vec![base.solve_hash.clone()];
        let variants = [
            WireAnalysisType::drop_test_default(),
            WireAnalysisType::DropTest {
                drop_height_m: 0.5,
                initial_velocity_m_s: [0.0; 3],
                velocity_mode: Some(WireDropVelocityMode::AddToDropHeight),
                floor_normal: [0.0, 0.0, 1.0],
                floor_offset_m: 0.0005,
                floor_friction: 0.2,
                duration_s: 0.002,
                frames: 20,
                dt_scale: 0.85,
                nonlinear_geometry: true,
            },
            WireAnalysisType::DropTest {
                drop_height_m: 0.5,
                initial_velocity_m_s: [0.0; 3],
                velocity_mode: Some(WireDropVelocityMode::ReplaceDropHeight),
                floor_normal: [0.0, 0.0, 1.0],
                floor_offset_m: 0.0005,
                floor_friction: 0.2,
                duration_s: 0.002,
                frames: 20,
                dt_scale: 0.85,
                nonlinear_geometry: true,
            },
            WireAnalysisType::random_vibration_default(vec![[20.0, 0.01], [2000.0, 0.01]]),
            WireAnalysisType::random_vibration_default(vec![[20.0, 0.02], [2000.0, 0.02]]),
            WireAnalysisType::RandomVibration {
                direction: [1.0, 0.0, 0.0],
                damping_ratio: 0.02,
                psd_table: vec![[20.0, 0.01], [2000.0, 0.01]],
                log_log: true,
                max_modes: 15,
            },
        ];
        for analysis in variants {
            let mut st = study.clone();
            st.analysis = analysis;
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&k.geometry_hash, &k.mesh_hash, &k.stiffness_hash), (&base.geometry_hash, &base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&k.solve_hash), "every drop / PSD setting must re-solve");
            seen.push(k.solve_hash);
        }

        // A drop test without a velocity mode keys as the mode it resolves to, so storing that
        // mode on its next edit keeps its results: with a velocity, replace; without, add.
        let keyed = |velocity: [f64; 3], mode: Option<WireDropVelocityMode>| {
            let mut st = study.clone();
            st.analysis = WireAnalysisType::DropTest {
                drop_height_m: 0.2,
                initial_velocity_m_s: velocity,
                velocity_mode: mode,
                floor_normal: [0.0, 0.0, 1.0],
                floor_offset_m: 0.0005,
                floor_friction: 0.2,
                duration_s: 0.002,
                frames: 20,
                dt_scale: 0.85,
                nonlinear_geometry: true,
            };
            compute_staleness_keys("geo", &st, fp).solve_hash
        };
        let (add, replace, v) = (Some(WireDropVelocityMode::AddToDropHeight), Some(WireDropVelocityMode::ReplaceDropHeight), [0.0, 0.0, -2.0]);
        assert_eq!(keyed(v, None), keyed(v, replace));
        assert_ne!(keyed(v, None), keyed(v, add));
        assert_eq!(keyed([0.0; 3], None), keyed([0.0; 3], add));
    }

    #[test]
    fn arc_length_and_preload_keep_phase_4a_keys_until_set() {
        let fp = "fp";
        let mut nl = bare_study();
        nl.analysis = WireAnalysisType::nonlinear_default();
        let k_nl = compute_staleness_keys("geo", &nl, fp);
        // The Phase 4A formula, bit for bit: hash the Phase 4A shape of the variant.
        #[derive(Serialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Phase4a {
            NonlinearStatic { nonlinear_geometry: bool, initial_increment: f64, max_increments: u32, line_search: bool },
        }
        let phase4a_analysis = Phase4a::NonlinearStatic { nonlinear_geometry: true, initial_increment: 0.25, max_increments: 40, line_search: false };
        let expected = hash_stage("solve", &k_nl.stiffness_hash, &(PROTOCOL_VERSION, fp, &nl.loads, &phase4a_analysis));
        assert_eq!(k_nl.solve_hash, expected);

        let with = |arc: Option<WireArcLength>, preload: Vec<String>| {
            let mut st = nl.clone();
            st.analysis = WireAnalysisType::NonlinearStatic {
                nonlinear_geometry: true,
                initial_increment: 0.25,
                max_increments: 40,
                line_search: false,
                arc_length: arc,
                preload_loads: preload,
            };
            compute_staleness_keys("geo", &st, fp)
        };
        assert_eq!(with(None, Vec::new()), k_nl);
        let riks = with(Some(WireArcLength::default()), Vec::new());
        let riks_sph = with(Some(WireArcLength { spherical: true, max_load_factor: 1.0 }), Vec::new());
        let riks_2 = with(Some(WireArcLength { spherical: false, max_load_factor: 2.0 }), Vec::new());
        let bolt = with(None, vec!["Bolt".into()]);
        let both = with(None, vec!["Bolt".into(), "Service".into()]);
        let all = [&k_nl, &riks, &riks_sph, &riks_2, &bolt, &both];
        for (i, a) in all.iter().enumerate() {
            assert_eq!((&a.mesh_hash, &a.stiffness_hash), (&k_nl.mesh_hash, &k_nl.stiffness_hash));
            for b in &all[i + 1..] {
                assert_ne!(a.solve_hash, b.solve_hash);
            }
        }

        // The multi-body path folds them in the same way.
        let hashes = vec!["geo".to_owned()];
        let mats = vec![nl.material.clone()];
        assert_eq!(compute_multibody_staleness_keys(&hashes, &mats, &nl, fp), k_nl);
    }
}

#[cfg(test)]
mod phase5a_tests {
    use super::*;

    fn bare_study() -> FeaStudy {
        serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "body": "Body1",
            "material": {"name": "Aluminium", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 240e6,
                "conductivity_w_m_k": 167.0},
            "constraints": [{"kind": "fixed", "name": "Wall", "face_names": ["F1"]}],
            "loads": [{"kind": "force_on_faces", "name": "Push", "face_names": ["F2"], "force_n": [0.0, 0.0, -100.0]}]
        }))
        .unwrap()
    }

    fn summary_json() -> serde_json::Value {
        serde_json::json!({"protocol_version": 2, "job_id": "j", "study_id": "s", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 1e-6, "cad_volume_error_rel": null,
            "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0, "max_displacement_m": 0.0,
            "max_von_mises_pa": 0.0, "min_safety_factor": null, "applied_force_n": [0.0, 0.0, 0.0], "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1, "warnings": []})
    }

    fn cfd_summary() -> WireCfdSummary {
        WireCfdSummary {
            mode: WireFlowMode::External,
            grid_dims: [48, 24, 24],
            cell_size_m: 0.002,
            fluid_cells: 26_000,
            steps_run: 900,
            steady_converged: true,
            smagorinsky_enabled: None,
            max_velocity_m_s: 1.42,
            mean_inlet_pressure_pa: 0.8,
            mean_outlet_pressure_pa: 0.0,
            pressure_drop_pa: 0.8,
            drag_force_n: 0.012,
            lift_force_n: 0.001,
            total_force_n: [0.012, 0.0, -0.001],
            reynolds_number: 3300.0,
            min_temperature_c: Some(20.0),
            max_temperature_c: Some(48.2),
            max_solid_temperature_c: Some(48.2),
            streamlines: vec![WireStreamline { points_m: vec![[0.0, 0.0, 0.0], [0.01, 0.001, 0.0]], speed_m_s: vec![1.0, 1.2] }],
            convergence: None,
            fluid_conductivity_factor: Some(31.5),
        }
    }

    #[test]
    fn cfd_flow_defaults_and_roundtrips() {
        let bare: WireAnalysisType = serde_json::from_str(r#"{"kind": "cfd_flow"}"#).unwrap();
        assert_eq!(bare, WireAnalysisType::cfd_default());
        assert_eq!(
            bare,
            WireAnalysisType::CfdFlow {
                mode: WireFlowMode::External,
                flow_axis: WireFlowAxis::PlusX,
                inlet_velocity_m_s: 1.0,
                outlet_pressure_pa: 0.0,
                fluid_density_kg_m3: 1.204,
                fluid_viscosity_pa_s: 1.825e-5,
                fluid_conductivity_w_m_k: 0.0257,
                fluid_specific_heat_j_kg_k: 1007.0,
                cell_size_m: 0.0,
                max_steps: 10_000,
                thermal_coupling: false,
                inlet_temp_c: 20.0,
                solid_heat_power_w: 0.0,
                turbulence: false,
                inlet_faces: Vec::new(),
                outlet_faces: Vec::new(),
                inlet_face_refs: Vec::new(),
                outlet_face_refs: Vec::new(),
            }
        );
        assert!(bare.is_cfd() && !bare.is_cfd_thermal() && !bare.uses_structural() && !bare.uses_thermal() && !bare.is_static());

        let custom = WireAnalysisType::CfdFlow {
            mode: WireFlowMode::Internal,
            flow_axis: WireFlowAxis::MinusZ,
            inlet_velocity_m_s: 2.5,
            outlet_pressure_pa: 100.0,
            fluid_density_kg_m3: 998.2,
            fluid_viscosity_pa_s: 1.002e-3,
            fluid_conductivity_w_m_k: 0.598,
            fluid_specific_heat_j_kg_k: 4182.0,
            cell_size_m: 0.001,
            max_steps: 3000,
            thermal_coupling: true,
            inlet_temp_c: 15.0,
            solid_heat_power_w: 12.0,
            turbulence: true,
            inlet_faces: Vec::new(),
            outlet_faces: Vec::new(),
            inlet_face_refs: Vec::new(),
            outlet_face_refs: Vec::new(),
        };
        assert!(custom.is_cfd_thermal());
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!(value["kind"], "cfd_flow");
        assert_eq!(value["mode"], "internal");
        assert_eq!(value["flow_axis"], "minus_z");
        assert_eq!(serde_json::from_value::<WireAnalysisType>(value).unwrap(), custom);
    }

    #[test]
    fn flow_enums_use_snake_case_names() {
        let names: Vec<serde_json::Value> = WireFlowAxis::ALL.iter().map(|a| serde_json::to_value(a).unwrap()).collect();
        assert_eq!(names, serde_json::json!(["plus_x", "minus_x", "plus_y", "minus_y", "plus_z", "minus_z"]).as_array().unwrap().clone());
        assert_eq!(serde_json::to_value(WireFlowMode::External).unwrap(), "external");
        assert_eq!(serde_json::to_value(WireFlowMode::Internal).unwrap(), "internal");
        assert_eq!((WireFlowMode::default(), WireFlowAxis::default()), (WireFlowMode::External, WireFlowAxis::PlusX));
        let labels: Vec<&str> = WireFlowAxis::ALL.iter().map(|a| a.label()).collect();
        assert_eq!(labels, ["+X", "-X", "+Y", "-Y", "+Z", "-Z"]);
        let axes: Vec<usize> = WireFlowAxis::ALL.iter().map(|a| a.axis_index()).collect();
        assert_eq!(axes, [0, 0, 1, 1, 2, 2]);
        assert_eq!((WireFlowAxis::MinusY.unit(), WireFlowAxis::PlusZ.unit()), ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]));
        assert!(serde_json::from_str::<WireFlowAxis>(r#""sideways""#).is_err());
        assert_eq!((FIELD_VELOCITY_MAG, FIELD_PRESSURE), ("velocity_mag", "pressure"));
        // The components pair into one vector as `<base>_x/_y/_z`, as the heat flux's do.
        assert_eq!((FIELD_VELOCITY_X, FIELD_VELOCITY_Y, FIELD_VELOCITY_Z), ("velocity_x", "velocity_y", "velocity_z"));
    }

    #[test]
    fn cfd_summary_roundtrips_and_is_optional_on_the_result() {
        let plain: WireResultSummary = serde_json::from_value(summary_json()).unwrap();
        assert!(plain.cfd.is_none());
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("cfd").is_none(), "an absent CFD block must not be written");

        let with = WireResultSummary { cfd: Some(cfd_summary()), ..plain };
        let text = serde_json::to_string(&with).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&text).unwrap(), with);

        // Without thermal coupling or streamlines the optional fields are left out.
        assert!(cfd_summary().solid_temperature_indicative(), "a raised fluid conductivity makes the part temperatures indicative");
        let isothermal = WireCfdSummary {
            min_temperature_c: None,
            max_temperature_c: None,
            max_solid_temperature_c: None,
            streamlines: Vec::new(),
            fluid_conductivity_factor: None,
            ..cfd_summary()
        };
        assert!(!isothermal.solid_temperature_indicative());
        let value = serde_json::to_value(&isothermal).unwrap();
        for key in ["min_temperature_c", "max_temperature_c", "max_solid_temperature_c", "streamlines", "fluid_conductivity_factor"] {
            assert!(value.get(key).is_none(), "{key} must be left out");
        }
        assert_eq!(value["mode"], "external");
        assert_eq!(value["grid_dims"], serde_json::json!([48, 24, 24]));
        assert_eq!(serde_json::from_value::<WireCfdSummary>(value).unwrap(), isothermal);

        let line = WireStreamline { points_m: vec![[1.0, 2.0, 3.0]], speed_m_s: vec![0.5] };
        let value = serde_json::to_value(&line).unwrap();
        assert_eq!(value, serde_json::json!({"points_m": [[1.0, 2.0, 3.0]], "speed_m_s": [0.5]}));
        assert_eq!(serde_json::from_value::<WireStreamline>(value).unwrap(), line);
    }

    #[test]
    fn cfd_convergence_record_roundtrips_and_older_summaries_parse() {
        // Absence on older results is distinct from a worker that ran without a model.
        assert!(serde_json::to_value(cfd_summary()).unwrap().get("smagorinsky_enabled").is_none());
        for enabled in [false, true] {
            let summary = WireCfdSummary { smagorinsky_enabled: Some(enabled), ..cfd_summary() };
            let saved = serde_json::to_value(&summary).unwrap();
            assert_eq!(saved["smagorinsky_enabled"], enabled);
            assert_eq!(serde_json::from_value::<WireCfdSummary>(saved).unwrap(), summary);
        }
        // An older worker's summary has no convergence record and still parses.
        let mut old = serde_json::to_value(cfd_summary()).unwrap();
        assert!(old.get("convergence").is_none(), "an absent record must not be written");
        old.as_object_mut().unwrap().remove("streamlines");
        assert_eq!(serde_json::from_value::<WireCfdSummary>(old).unwrap().convergence, None);

        let record = WireCfdConvergence {
            stop_reason: WireCfdStopReason::StepLimit,
            tolerance: 1e-3,
            window_steps: 412,
            averaged: true,
            residuals: vec![
                WireCfdResidual { quantity: "velocity".into(), value: 4.2e-3, window_steps: None },
                WireCfdResidual { quantity: "temperature".into(), value: 1.7e-2, window_steps: None },
                WireCfdResidual { quantity: "drag".into(), value: 9.0e-3, window_steps: Some(1236) },
            ],
        };
        assert_eq!(record.largest_residual().map(|r| r.quantity.as_str()), Some("temperature"));
        let with = WireCfdSummary { steady_converged: false, convergence: Some(record), ..cfd_summary() };
        let value = serde_json::to_value(&with).unwrap();
        assert_eq!(value["convergence"]["stop_reason"], "step_limit");
        assert_eq!(value["convergence"]["window_steps"], 412);
        assert!(value["convergence"]["residuals"][0].get("window_steps").is_none());
        assert_eq!(value["convergence"]["residuals"][2]["window_steps"], 1236);
        assert_eq!(value["convergence"]["averaged"], true);
        assert_eq!(value["convergence"]["residuals"][2]["quantity"], "drag");
        assert_eq!(serde_json::from_value::<WireCfdSummary>(value).unwrap(), with);

        // The worker's JSON for a steady run: no averaging flag, no residuals left out.
        let steady: WireCfdConvergence =
            serde_json::from_value(serde_json::json!({"stop_reason": "steady", "tolerance": 1e-3, "window_steps": 904})).unwrap();
        assert_eq!(steady.stop_reason, WireCfdStopReason::Steady);
        assert!(!steady.averaged && steady.largest_residual().is_none());
        let text = serde_json::to_string(&steady).unwrap();
        assert!(!text.contains("averaged") && !text.contains("residuals"), "{text}");
        let nan = WireCfdConvergence {
            residuals: vec![
                WireCfdResidual { quantity: "velocity".into(), value: 0.5, window_steps: None },
                WireCfdResidual { quantity: "drag".into(), value: f64::NAN, window_steps: None },
            ],
            ..steady
        };
        assert_eq!(nan.largest_residual().map(|r| r.quantity.as_str()), Some("drag"), "a residual that is not a number is the worst");
    }

    #[test]
    fn cfd_flow_invalidates_only_the_solve_hash() {
        let fp = "fp";
        let study = bare_study();
        let base = compute_staleness_keys("geo", &study, fp);
        let cfd = |f: &dyn Fn(&mut WireAnalysisType)| {
            let mut a = WireAnalysisType::cfd_default();
            f(&mut a);
            a
        };
        let variants = [
            WireAnalysisType::cfd_default(),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { mode, .. } = a {
                    *mode = WireFlowMode::Internal;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { flow_axis, .. } = a {
                    *flow_axis = WireFlowAxis::MinusY;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { inlet_velocity_m_s, .. } = a {
                    *inlet_velocity_m_s = 3.0;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { cell_size_m, .. } = a {
                    *cell_size_m = 0.002;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { thermal_coupling, .. } = a {
                    *thermal_coupling = true;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { solid_heat_power_w, .. } = a {
                    *solid_heat_power_w = 5.0;
                }
            }),
            cfd(&|a| {
                if let WireAnalysisType::CfdFlow { turbulence, .. } = a {
                    *turbulence = true;
                }
            }),
        ];
        let mut seen = vec![base.solve_hash.clone()];
        for analysis in variants {
            let mut st = study.clone();
            st.analysis = analysis;
            let k = compute_staleness_keys("geo", &st, fp);
            assert_eq!((&k.geometry_hash, &k.mesh_hash, &k.stiffness_hash), (&base.geometry_hash, &base.mesh_hash, &base.stiffness_hash));
            assert!(!seen.contains(&k.solve_hash), "every CFD setting must re-solve");
            seen.push(k.solve_hash);
        }
    }

    #[test]
    fn earlier_analysis_kinds_keep_their_keys() {
        // The Phase 3 static formula, bit for bit.
        let fp = "fp";
        let study = bare_study();
        let k = compute_staleness_keys("geo", &study, fp);
        let mesh = hash_stage("mesh", "geo", &study.mesh);
        let stiffness = hash_stage("stiffness", &mesh, &(&study.material, &study.constraints));
        let solve = hash_stage("solve", &stiffness, &(PROTOCOL_VERSION, fp, &study.loads));
        assert_eq!((k.mesh_hash, k.stiffness_hash, k.solve_hash), (mesh, stiffness.clone(), solve));
        // A non-static kind still hashes its own JSON form.
        let mut modal = study.clone();
        modal.analysis = WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        let km = compute_staleness_keys("geo", &modal, fp);
        assert_eq!(km.solve_hash, hash_stage("solve", &stiffness, &(PROTOCOL_VERSION, fp, &modal.loads, &modal.analysis)));
    }

    #[test]
    fn document_data_validate_version_accepts_current_and_rejects_v0_and_newer() {
        let v1 = FeaDocumentData { version: STUDY_SCHEMA_VERSION, studies: Vec::new() };
        assert_eq!(v1.validate_version(), Ok(()));

        let v0 = FeaDocumentData { version: 0, studies: Vec::new() };
        let err0 = v0.validate_version().unwrap_err();
        assert!(err0.contains('0'), "v0 message should name version 0: {err0}");
        assert!(err0.contains(&STUDY_SCHEMA_VERSION.to_string()), "v0 message should name supported version: {err0}");
        assert!(err0.contains("update SolidCraft"), "v0 message should advise updating: {err0}");

        let v99 = FeaDocumentData { version: 99, studies: Vec::new() };
        let err99 = v99.validate_version().unwrap_err();
        assert!(err99.contains("99"), "v99 message should name version 99: {err99}");
        assert!(err99.contains(&STUDY_SCHEMA_VERSION.to_string()), "v99 message should name supported version: {err99}");
        assert!(err99.contains("update SolidCraft"), "v99 message should advise updating: {err99}");
    }
}
