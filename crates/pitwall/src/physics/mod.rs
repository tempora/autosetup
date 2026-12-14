/* Four-wheel quasi-steady-state (QSS) mechanical vehicle model.
   Evaluates limit lateral acceleration, slow-exit traction, and understeer
   angle from physical and normalised setup coordinates via lateral load
   transfer distribution (LLTD, including detached ARBs, corner packers, and
   static-rake roll-centre shift), power-law tyre load sensitivity μ(Fz),
   aero balance with heave-pitch dynamic rake (corner + third springs),
   longitudinal load transfer, a smooth-min per-axle friction circle,
   slow-damper transient pitch, fast-bump compliance, a two-wheel rear axle
   with a locking differential, and wheelspin-gated traction control on exit.

   Rear axle (RearAxle term): each rear wheel carries its own vertical load and
   friction circle.  The diff's locking force at the contact patch is
   preload / TYRE_RADIUS_M plus the active ramp's share of the axle force; it
   sends torque to the slower (inside) wheel until that wheel runs out of grip,
   after which the spinning inside wheel hands drive to the outside wheel up to
   the same lock.  The left/right drive difference is a yaw moment
   Mz = (Fx_out − Fx_in)·t/2 (positive turns the car in), applied to the axle
   balance through Fy_r = (m·a_y·a + Mz)/L, Fy_f = (m·a_y·b − Mz)/L.

   Sign conventions: positive understeer angle means understeer; positive rake
   means higher rear ride height; a_lon is + accelerating, − braking.  Under
   braking the front axle carries the brake-bias share of the longitudinal
   force; under drive the driven axles carry it (AWD hybrid front drive engages
   above AWD_DEPLOY_MS).  Straight-line Braking precedes turn-in, so it spends
   no lateral grip and carries zero kinematic cornering understeer.

   Each optional physics term can be switched off through `Terms` so holdout
   validation can prove that every shipped term improves real-data accuracy.  */

pub mod calibrate;
pub mod calibration;

use serde::{Deserialize, Serialize};

use crate::chassis::{Axle, CarClass, CornerPhase};
use crate::metrics::balance::CellTravel;
use crate::setup::MechanicalSetup;
use crate::units::{Degrees, Gs, MetersPerSec, Newtons, GRAVITY};

const MAX_LONG_UTILISATION: f64 = 0.85;
// Effective fraction of exit a_lat_p95 simultaneous with full-throttle exit drive,
// and utilisation scaling for predicted exit traction deltas.
const ALAT_TRAC_COUPLING: f64 = 0.55;
const TRACTION_UTILISATION: f64 = 0.40;
// Speed threshold (m/s) above which LMH AWD front hybrid motor deploys (~180 km/h)
// and its share of drive torque.
const AWD_DEPLOY_MS: f64 = 50.0;
const AWD_FRONT_DRIVE_SHARE: f64 = 0.22;
// Smooth-min sharpness blending front/rear axle lateral capacity caps without a
// discontinuous limit flip under braking or load transfer.
const SMOOTH_MIN_K: f64 = 6.5;
// Nominal reference wheel spring rate (N/mm) mapping physical spring labels onto
// the dimensionless roll-stiffness scale, plus third-spring heave weight.
const SPRING_REF_N_MM: f64 = 180.0;
const THIRD_SPRING_HEAVE_WEIGHT: f64 = 0.35;
// Reference static rake (mm) and nominal swing (mm) mapping physical rake_mm onto
// the dimensionless aero/mechanical rake scale.
const RAKE_REF_MM: f64 = 20.0;
const RAKE_SPAN_MM: f64 = 30.0;
// Phase-orthogonal static toe balance gain (deg) and quadratic lateral scrub penalty (g).
const TOE_GAIN_DEG: f64 = 0.08;
const TOE_SCRUB_G: f64 = 0.04;
// Exit wheelspin (slip ratio) at which the TC gains apply in full.
pub const TC_WHEELSPIN_REF: f64 = 0.02;
// Kinematic vertical-travel and bumpstop-engagement parameters validated on LMU
// 100 Hz Susp Pos holdout pairs.
const SPRING_TRAVEL_BETA: f64 = 0.20;
const SPRING_SPAN_BETA: f64 = 0.30;
const RIDE_HEIGHT_WALL_GAIN: f64 = 0.65;
const BUMPSTOP_FREE_MARGIN_MM: f64 = 18.0;
// Corner bumpstop wall contact above BUMPSTOP_FREE_SHARE adds nonlinear roll
// stiffness on that axle (shifting LLTD toward it) and degrades bump grip.
const BUMPSTOP_FREE_SHARE: f64 = 0.15;
const BUMPSTOP_ROLL_K: f64 = 2.0;
const BUMPSTOP_GRIP_LOSS_G: f64 = 0.12;
// Loaded rear tyre radius converting diff torque (Nm) into contact-patch force.
const TYRE_RADIUS_M: f64 = 0.34;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CornerState {
    pub speed: MetersPerSec,
    pub phase: CornerPhase,
    // Measured longitudinal acceleration of the stint in this phase.
    pub a_lon: Gs,
    // Measured lateral demand (p95 |a_lat|) the traction prediction is taken at.
    pub a_lat: Gs,
    // Measured driven-wheel slip ratio (metrics::balance::CellStats::wheelspin; 0 unknown).
    #[serde(default)]
    pub wheelspin: f64,
    // Measured per-axle share of this cell spent on the corner bumpstop/packer wall (0..1).
    #[serde(default)]
    pub bumpstop_share: Axle<f64>,
    // Compact per-axle headroom and dynamic-compression quantiles in this cell.
    #[serde(default)]
    pub travel: Axle<Option<CellTravel>>,
    // Measured per-pass ABS active time (s) in this cell.
    #[serde(default)]
    pub abs_s: f64,
    // Driven stint's spring, ride-height and packer reference anchoring travel predictions.
    #[serde(default)]
    pub ref_spring: Option<Axle<f64>>,
    #[serde(default)]
    pub ref_spring_n_mm: Option<Axle<Option<f64>>>,
    #[serde(default)]
    pub ref_ride_height_mm: Option<Axle<Option<f64>>>,
    #[serde(default)]
    pub ref_packers_mm: Option<Axle<f64>>,
}

impl CornerState {
    #[inline]
    pub const fn steady(speed: MetersPerSec, phase: CornerPhase) -> Self {
        Self {
            speed,
            phase,
            a_lon: Gs::ZERO,
            a_lat: Gs::ZERO,
            wheelspin: 0.0,
            bumpstop_share: Axle::new(0.0, 0.0),
            travel: Axle::new(None, None),
            abs_s: 0.0,
            ref_spring: None,
            ref_spring_n_mm: None,
            ref_ride_height_mm: None,
            ref_packers_mm: None,
        }
    }

    // A cell as the stint drove it.
    pub fn of_cell(c: &crate::metrics::balance::CellStats) -> Self {
        // High-speed exits with no TC activation carry high-gear drive_slip
        // noise rather than traction-limited wheelspin; suppress it so TC
        // cannot masquerade as an aero-stability lever.
        let wheelspin = if c.cell.phase == CornerPhase::Exit
            && c.v_min >= crate::validation::SLOW_EXIT_MAX
            && c.tc_s.raw() < 0.01
        {
            0.0
        } else {
            c.wheelspin.unwrap_or(0.0)
        };
        Self {
            speed: c.v_min,
            phase: c.cell.phase,
            a_lon: c.a_lon,
            a_lat: c.a_lat_p95,
            wheelspin,
            bumpstop_share: c.bumpstop_share(),
            travel: c.travel,
            abs_s: c.abs_s.raw(),
            ref_spring: None,
            ref_spring_n_mm: None,
            ref_ride_height_mm: None,
            ref_packers_mm: None,
        }
    }

    // Anchors corner travel and bumpstop predictions on the stint's driven setup.
    #[inline]
    pub fn anchored_on(mut self, driven: &MechanicalSetup) -> Self {
        self.ref_spring = Some(driven.spring);
        self.ref_spring_n_mm = Some(driven.spring_n_mm);
        self.ref_ride_height_mm = Some(driven.ride_height_mm);
        self.ref_packers_mm = Some(driven.packers_mm);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CornerPrediction {
    pub max_lat_g: Gs,
    // Drive acceleration the driven axles can still deliver at the state's
    // lateral demand (friction circle combined with engine power envelope).
    pub traction_g: Gs,
    pub understeer: Degrees,
    pub lltd_front: f64,
    pub vertical_front: f64,
}

pub trait MechanicalModel {
    fn evaluate(&self, setup: &MechanicalSetup, state: CornerState) -> CornerPrediction;

    // Ratio of aerodynamic drag (Cd·A) of `cand` relative to `base`.
    fn drag_ratio(&self, _cand: &MechanicalSetup, _base: &MechanicalSetup) -> f64 {
        1.0
    }
}

// Declares the switchable physics terms once: the Term enum, the Terms flag
// set, and the iteration order used by ablation reports.
macro_rules! define_terms {
    ($($variant:ident => $field:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Term { $($variant),+ }

        impl Term {
            pub const ALL: &'static [Term] = &[$(Term::$variant),+];
        }

        // A flag missing from a stored calibration takes Terms::default().
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Terms { $(pub $field: bool),+ }

        impl Terms {
            pub const ALL: Self = Self { $($field: true),+ };
            pub const NONE: Self = Self { $($field: false),+ };

            #[inline]
            pub const fn enabled(self, term: Term) -> bool {
                match term { $(Term::$variant => self.$field),+ }
            }

            #[inline]
            pub fn with(mut self, term: Term, on: bool) -> Self {
                match term { $(Term::$variant => self.$field = on),+ }
                self
            }
        }
    };
}

define_terms! {
    LoadSensitivity => load_sensitivity,
    AeroBalance => aero_balance,
    MechRake => mech_rake,
    HeavePitch => heave_pitch,
    Diff => diff,
    LongitudinalTransfer => longitudinal_transfer,
    FrictionCircle => friction_circle,
    DamperPitch => damper_pitch,
    Packers => packers,
    FastBump => fast_bump,
    Tc => tc,
    RearAxle => rear_axle,
}

impl Term {
    // Terms that ablation may switch off. LoadSensitivity is core to 4-wheel
    // LLTD: without it, lateral load transfer cancels and springs/ARBs do zero.
    pub const OPTIONAL: &'static [Term] = &[
        Term::AeroBalance,
        Term::MechRake,
        Term::HeavePitch,
        Term::Diff,
        Term::LongitudinalTransfer,
        Term::FrictionCircle,
        Term::DamperPitch,
        Term::Packers,
        Term::FastBump,
        Term::Tc,
        Term::RearAxle,
    ];
}

impl Terms {
    // Minimum physically meaningful 4-wheel model (LLTD active via tyre load sensitivity).
    pub const CORE: Self = Self {
        load_sensitivity: true,
        aero_balance: false,
        mech_rake: false,
        heave_pitch: false,
        diff: false,
        longitudinal_transfer: false,
        friction_circle: false,
        damper_pitch: false,
        packers: false,
        fast_bump: false,
        tc: false,
        rear_axle: false,
    };
}

impl Default for Terms {
    fn default() -> Self {
        Self::ALL
    }
}

fn default_drag_wing_span() -> f64 { 0.045 }
fn default_drag_front_wing_span() -> f64 { 0.02 }
fn default_drag_rake_gain() -> f64 { 0.01 }
fn default_tc_gain_deg() -> f64 { 0.25 }
fn default_rake_mech_lltd_gain() -> f64 { 0.06 }
fn default_heave_pitch_gain() -> f64 { 0.10 }
fn default_packer_roll_gain() -> f64 { 0.04 }
fn default_fast_bump_grip_gain() -> f64 { 0.08 }
fn default_damper_pitch_gain_deg() -> f64 { 0.14 }
fn default_brake_bias_gain_deg() -> f64 { 0.40 }
fn default_alon_lat_coupling() -> f64 { 0.15 }
fn default_alon_ua_coupling() -> f64 { 0.32 }
fn default_power_kw() -> f64 { 400.0 }
fn default_diff_ramp_lock() -> f64 { 0.40 }
fn default_engine_brake_g() -> f64 { 0.08 }

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VehicleParams {
    pub mass_kg: f64,
    pub static_front_weight: f64,
    pub cg_height_m: f64,
    pub wheelbase_m: f64,
    pub track_width: Axle<f64>,
    pub spring_roll_range: Axle<(f64, f64)>,
    pub arb_roll_range: Axle<(f64, f64)>,
    // Front share of brake force across the brake-bias setting range.
    pub brake_bias_range: (f64, f64),
    // Front share of drive force (0 for rear-wheel drive; AWD overrides above AWD_DEPLOY_MS).
    pub drive_front_share: f64,
    // Peak engine power (kW) bounding slow-exit traction against speed.
    #[serde(default = "default_power_kw")]
    pub power_kw: f64,
    pub mu_nominal: f64,
    pub fz_ref: Newtons,
    // Power-law load sensitivity exponent: μ = μ_nominal · (Fz / Fz_ref)^(−load_sensitivity).
    pub load_sensitivity: f64,
    pub aero_cl_a: f64, // 0.5 * rho * Cl * A, N/(m/s)^2
    pub aero_wing_span: f64,
    pub aero_front_base: f64,
    pub aero_rake_gain: f64,
    pub aero_wing_balance_gain: f64,
    // LLTD reduction per unit static rake from roll-centre height / geometric transfer.
    #[serde(default = "default_rake_mech_lltd_gain")]
    pub rake_mech_lltd_gain: f64,
    // Dynamic rake sensitivity to differential front/rear heave compression.
    #[serde(default = "default_heave_pitch_gain")]
    pub heave_pitch_gain: f64,
    // Fractional Cd·A swing across rear wing [0, 1], front wing [0, 1], and rake.
    #[serde(default = "default_drag_wing_span")]
    pub aero_drag_wing_span: f64,
    #[serde(default = "default_drag_front_wing_span")]
    pub aero_drag_front_wing_span: f64,
    #[serde(default = "default_drag_rake_gain")]
    pub aero_drag_rake_gain: f64,
    pub understeer_gain_deg: f64,
    pub diff_gain_deg: f64,
    // Share of the axle drive (or engine-braking) force a fully closed ramp locks.
    #[serde(default = "default_diff_ramp_lock")]
    pub diff_ramp_lock: f64,
    // Off-throttle engine braking at the rear axle (g) on turn-in.
    #[serde(default = "default_engine_brake_g")]
    pub engine_brake_g: f64,
    // Trail-braking balance sensitivity (deg per 10% front bias at 1.0 g decel).
    #[serde(default = "default_brake_bias_gain_deg")]
    pub brake_bias_gain_deg: f64,
    // Slow-damper transient pitch balance sensitivity (deg) across [0, 1] on Entry/Exit.
    #[serde(default = "default_damper_pitch_gain_deg")]
    pub damper_pitch_gain_deg: f64,
    // Added roll stiffness per mm of corner packer thickness.
    #[serde(default = "default_packer_roll_gain")]
    pub packer_roll_gain: f64,
    // Mechanical grip compliance gain (g) from softer fast bump across [0, 1].
    #[serde(default = "default_fast_bump_grip_gain")]
    pub fast_bump_grip_gain: f64,
    // Effective fraction of phase-mean a_lon simultaneous with peak a_lat and with ua.
    #[serde(default = "default_alon_lat_coupling")]
    pub alon_lat_coupling: f64,
    #[serde(default = "default_alon_ua_coupling")]
    pub alon_ua_coupling: f64,
    // Exit understeer (deg) across each TC setting's range at TC_WHEELSPIN_REF.
    #[serde(default = "default_tc_gain_deg")]
    pub tc_map_gain_deg: f64,
    #[serde(default = "default_tc_gain_deg")]
    pub tc_cut_gain_deg: f64,
    #[serde(default = "default_tc_gain_deg")]
    pub tc_slip_gain_deg: f64,
}

/* Class baselines are published-spec starting points (mass with driver,
   wheelbase, track, power) plus rough tyre/aero figures; `calibrate` fits them
   against real holdout pairs before they are trusted.  */
impl VehicleParams {
    pub const fn gt3_baseline() -> Self {
        Self {
            mass_kg: 1320.0,
            static_front_weight: 0.48,
            cg_height_m: 0.44,
            wheelbase_m: 2.65,
            track_width: Axle::new(1.66, 1.66),
            spring_roll_range: Axle::new((1.0, 1.55), (1.0, 1.55)),
            arb_roll_range: Axle::new((0.2, 2.0), (0.2, 2.0)),
            brake_bias_range: (0.50, 0.62),
            drive_front_share: 0.0,
            power_kw: 400.0,
            mu_nominal: 1.55,
            fz_ref: Newtons::new(3300.0),
            load_sensitivity: 0.14,
            aero_cl_a: 0.95,
            aero_wing_span: 0.30,
            aero_front_base: 0.44,
            aero_rake_gain: 0.14,
            aero_wing_balance_gain: -0.18,
            rake_mech_lltd_gain: 0.06,
            heave_pitch_gain: 0.10,
            aero_drag_wing_span: 0.045,
            aero_drag_front_wing_span: 0.02,
            aero_drag_rake_gain: 0.010,
            understeer_gain_deg: 6.0,
            diff_gain_deg: 0.35,
            diff_ramp_lock: 0.40,
            engine_brake_g: 0.08,
            brake_bias_gain_deg: 0.40,
            damper_pitch_gain_deg: 0.14,
            packer_roll_gain: 0.04,
            fast_bump_grip_gain: 0.08,
            alon_lat_coupling: 0.15,
            alon_ua_coupling: 0.32,
            tc_map_gain_deg: 0.25,
            tc_cut_gain_deg: 0.25,
            tc_slip_gain_deg: 0.25,
        }
    }

    pub const fn lmp2_baseline() -> Self {
        Self {
            mass_kg: 1010.0,
            static_front_weight: 0.45,
            cg_height_m: 0.30,
            wheelbase_m: 3.00,
            track_width: Axle::new(1.60, 1.55),
            spring_roll_range: Axle::new((1.0, 1.85), (1.0, 1.85)),
            arb_roll_range: Axle::new((0.3, 2.4), (0.3, 2.4)),
            brake_bias_range: (0.50, 0.60),
            drive_front_share: 0.0,
            power_kw: 440.0,
            mu_nominal: 1.70,
            fz_ref: Newtons::new(3000.0),
            load_sensitivity: 0.16,
            aero_cl_a: 2.0,
            aero_wing_span: 0.25,
            aero_front_base: 0.42,
            aero_rake_gain: 0.12,
            aero_wing_balance_gain: -0.14,
            rake_mech_lltd_gain: 0.04,
            heave_pitch_gain: 0.10,
            aero_drag_wing_span: 0.08,
            aero_drag_front_wing_span: 0.03,
            aero_drag_rake_gain: 0.015,
            understeer_gain_deg: 5.0,
            diff_gain_deg: 0.30,
            diff_ramp_lock: 0.40,
            engine_brake_g: 0.08,
            brake_bias_gain_deg: 0.40,
            damper_pitch_gain_deg: 0.14,
            packer_roll_gain: 0.04,
            fast_bump_grip_gain: 0.05,
            alon_lat_coupling: 0.18,
            alon_ua_coupling: 0.32,
            tc_map_gain_deg: 0.25,
            tc_cut_gain_deg: 0.25,
            tc_slip_gain_deg: 0.25,
        }
    }

    pub const fn lmp2_elms_baseline() -> Self {
        let mut p = Self::lmp2_baseline();
        p.aero_cl_a = 2.25;
        p
    }

    pub const fn hyper_baseline() -> Self {
        Self {
            mass_kg: 1110.0,
            static_front_weight: 0.47,
            cg_height_m: 0.32,
            wheelbase_m: 3.15,
            track_width: Axle::new(1.65, 1.60),
            spring_roll_range: Axle::new((1.0, 1.80), (1.0, 1.80)),
            arb_roll_range: Axle::new((0.3, 2.4), (0.3, 2.4)),
            brake_bias_range: (0.48, 0.60),
            drive_front_share: 0.0,
            power_kw: 510.0,
            mu_nominal: 1.70,
            fz_ref: Newtons::new(3300.0),
            load_sensitivity: 0.16,
            aero_cl_a: 2.1,
            aero_wing_span: 0.20,
            aero_front_base: 0.43,
            aero_rake_gain: 0.10,
            aero_wing_balance_gain: -0.08,
            rake_mech_lltd_gain: 0.01,
            heave_pitch_gain: 0.08,
            aero_drag_wing_span: 0.10,
            aero_drag_front_wing_span: 0.03,
            aero_drag_rake_gain: 0.015,
            understeer_gain_deg: 6.5,
            diff_gain_deg: 0.35,
            diff_ramp_lock: 0.40,
            engine_brake_g: 0.08,
            brake_bias_gain_deg: 0.45,
            damper_pitch_gain_deg: 0.18,
            packer_roll_gain: 0.04,
            fast_bump_grip_gain: 0.05,
            alon_lat_coupling: 0.30,
            alon_ua_coupling: 0.40,
            tc_map_gain_deg: 0.35,
            tc_cut_gain_deg: 0.35,
            tc_slip_gain_deg: 0.30,
        }
    }

    pub const fn for_class(class: CarClass) -> Self {
        match class {
            CarClass::Gt3 | CarClass::Other => Self::gt3_baseline(),
            CarClass::Lmp2 => Self::lmp2_baseline(),
            CarClass::Lmp2Elms => Self::lmp2_elms_baseline(),
            CarClass::Hyper => Self::hyper_baseline(),
        }
    }
}

// Rear wheel forces (N) from QssModel::rear_split.
#[derive(Debug, Clone, Copy)]
struct RearSplit {
    fx_in: f64,
    fx_out: f64,
    cap_in: f64,
    cap_out: f64,
}

impl RearSplit {
    // Lateral force the two rear wheels can still carry beside their drive.
    fn lateral(self) -> f64 {
        let left = |cap: f64, fx: f64| {
            let used = if cap > 0.0 { (fx.abs() / cap).min(MAX_LONG_UTILISATION) } else { 0.0 };
            cap * (1.0 - used * used).sqrt()
        };
        left(self.cap_in, self.fx_in) + left(self.cap_out, self.fx_out)
    }

    #[inline]
    fn delivered(self) -> f64 {
        self.fx_in + self.fx_out
    }

    // Yaw moment (N·m) from uneven drive; positive turns the car in.
    #[inline]
    fn yaw_moment(self, track: f64) -> f64 {
        0.5 * track * (self.fx_out - self.fx_in)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct QssModel {
    pub params: VehicleParams,
    pub terms: Terms,
}

impl QssModel {
    pub const fn new(params: VehicleParams) -> Self {
        Self { params, terms: Terms::ALL }
    }

    pub const fn with_terms(params: VehicleParams, terms: Terms) -> Self {
        Self { params, terms }
    }

    // Predicted corner bumpstop/packer contact share (0..1 per axle) using static-sag-
    // cancelling kinematics anchored on the stint's measured per-cell headroom quantiles.
    // Because LMU's ride-height adjuster holds static chassis height fixed across spring
    // changes, static sag cancels out of the wall gap:
    //   delta_h = c_rh * d_rh_mm - d_packer_mm - (k_ref / k_cand - 1) * dyn_mm
    pub fn bumpstop_engagement(&self, setup: &MechanicalSetup, state: CornerState) -> Axle<f64> {
        let one = |base_share: f64,
                   travel: Option<CellTravel>,
                   spr_cand: f64,
                   spr_ref: Option<f64>,
                   k_cand_n: Option<f64>,
                   k_ref_n: Option<f64>,
                   rh_cand_mm: Option<f64>,
                   rh_ref_mm: Option<f64>,
                   pkr_cand: f64,
                   pkr_ref: Option<f64>|
         -> f64 {
            let base = base_share.clamp(0.0, 1.0);
            let Some(tr) = travel else { return base };
            let k_ratio = spring_travel_ratio(k_ref_n, k_cand_n, spr_ref.unwrap_or(spr_cand), spr_cand, SPRING_TRAVEL_BETA);
            let d_rh = rh_cand_mm.zip(rh_ref_mm).map_or(0.0, |(c, r)| c - r);
            let d_pkr = pkr_ref.map_or(0.0, |pr| pkr_cand - pr);
            let delta_h = RIDE_HEIGHT_WALL_GAIN * d_rh - d_pkr - (k_ratio - 1.0) * tr.dyn_mm;
            if delta_h.abs() < 1e-9 {
                return base;
            }
            let base_shift = if tr.wall_detected { 0.0 } else { BUMPSTOP_FREE_MARGIN_MM };
            let cdf_0 = tr.cdf_at(base_shift);
            let cdf_1 = tr.cdf_at(base_shift + delta_h);
            (base + (cdf_1 - cdf_0)).clamp(0.0, 1.0)
        };
        Axle::new(
            one(
                state.bumpstop_share.front,
                state.travel.front,
                setup.spring.front,
                state.ref_spring.map(|s| s.front),
                setup.spring_n_mm.front,
                state.ref_spring_n_mm.and_then(|s| s.front),
                setup.ride_height_mm.front,
                state.ref_ride_height_mm.and_then(|r| r.front),
                setup.packers_mm.front,
                state.ref_packers_mm.map(|r| r.front),
            ),
            one(
                state.bumpstop_share.rear,
                state.travel.rear,
                setup.spring.rear,
                state.ref_spring.map(|s| s.rear),
                setup.spring_n_mm.rear,
                state.ref_spring_n_mm.and_then(|s| s.rear),
                setup.ride_height_mm.rear,
                state.ref_ride_height_mm.and_then(|r| r.rear),
                setup.packers_mm.rear,
                state.ref_packers_mm.map(|r| r.rear),
            ),
        )
    }

    // Predicts the ratio (span_B / span_A) of off-kerb compression span (p95 - p50)
    // after a spring change, accounting for un-pinning when p50 sits against a wall.
    pub fn predict_compression_span_ratio(
        k_ref_n_mm: Option<f64>,
        k_cand_n_mm: Option<f64>,
        spr_ref_frac: f64,
        spr_cand_frac: f64,
        p50_mm: f64,
        p95_mm: f64,
        z0_mm: f64,
        wall_threshold_mm: Option<f64>,
    ) -> f64 {
        let r = spring_travel_ratio(k_ref_n_mm, k_cand_n_mm, spr_ref_frac, spr_cand_frac, SPRING_SPAN_BETA);
        let span_a = (p95_mm - p50_mm).max(0.5);
        if let Some(w) = wall_threshold_mm {
            let wall_top = w + 3.0;
            if wall_top - p50_mm < 4.0 && r < 1.0 {
                // Stiffening un-pins p50 off the bumpstop while p95 stays near the stop.
                let p50_drop = (p50_mm - z0_mm).max(2.0) * (1.0 - r);
                return ((span_a + 0.5 * p50_drop) / span_a).min(2.5);
            }
        }
        r
    }

    #[inline]
    fn spring_stiffness(&self, range: (f64, f64), frac: f64, n_mm: Option<f64>) -> f64 {
        match n_mm {
            Some(k) if k > 20.0 => (k / SPRING_REF_N_MM).clamp(0.4, 3.0),
            _ => lerp(range, frac),
        }
    }

    pub fn lltd(&self, setup: &MechanicalSetup) -> f64 {
        self.lltd_with_bumpstops(setup, Axle::new(0.0, 0.0))
    }

    fn lltd_with_bumpstops(&self, setup: &MechanicalSetup, bumpstop: Axle<f64>) -> f64 {
        let p = &self.params;
        let k_spring = Axle::new(
            self.spring_stiffness(p.spring_roll_range.front, setup.spring.front, setup.spring_n_mm.front),
            self.spring_stiffness(p.spring_roll_range.rear, setup.spring.rear, setup.spring_n_mm.rear),
        );
        let k_arb = Axle::new(
            if setup.arb_detached.front { 0.0 } else { lerp(p.arb_roll_range.front, setup.arb.front) },
            if setup.arb_detached.rear { 0.0 } else { lerp(p.arb_roll_range.rear, setup.arb.rear) },
        );
        let k_pkr = if self.terms.packers {
            Axle::new(p.packer_roll_gain * setup.packers_mm.front, p.packer_roll_gain * setup.packers_mm.rear)
        } else {
            Axle::new(0.0, 0.0)
        };
        let k_bs = Axle::new(
            BUMPSTOP_ROLL_K * (bumpstop.front - BUMPSTOP_FREE_SHARE).max(0.0),
            BUMPSTOP_ROLL_K * (bumpstop.rear - BUMPSTOP_FREE_SHARE).max(0.0),
        );
        let mut share = Axle::new(
            k_spring.front + k_arb.front + k_pkr.front + k_bs.front,
            k_spring.rear + k_arb.rear + k_pkr.rear + k_bs.rear,
        )
        .front_share();
        if self.terms.mech_rake {
            share = (share - p.rake_mech_lltd_gain * setup_rake_coord(setup)).clamp(0.15, 0.85);
        }
        share
    }

    // Clamp load transfer to [-fz_axle/2, +fz_axle/2] so fz_in + fz_out == fz_axle.
    fn axle_max_fy(&self, fz_axle: f64, delta_fz: f64) -> f64 {
        let half = 0.5 * fz_axle.max(0.0);
        let d = delta_fz.clamp(-half, half);
        self.tyre_fy(half - d) + self.tyre_fy(half + d)
    }

    #[inline]
    fn tyre_fy(&self, fz: f64) -> f64 {
        if fz <= 0.0 {
            return 0.0;
        }
        let p = &self.params;
        if !self.terms.load_sensitivity {
            return p.mu_nominal * fz;
        }
        let ratio = (fz / p.fz_ref.raw().max(1.0)).clamp(0.1, 4.0);
        let mu = (p.mu_nominal * ratio.powf(-p.load_sensitivity)).max(0.2);
        mu * fz
    }

    // Diff locking force (N at the contact patch) for a signed rear axle force:
    // preload plus the power (fx > 0) or coast (fx < 0) ramp's share of |fx|.
    fn diff_lock(&self, setup: &MechanicalSetup, fx: f64) -> f64 {
        let preload_nm = setup.diff_preload_nm.unwrap_or(60.0 + 100.0 * (setup.diff_preload - 0.5)).max(0.0);
        let ramp = if fx >= 0.0 { setup.diff_power } else { setup.diff_coast };
        preload_nm / TYRE_RADIUS_M + self.params.diff_ramp_lock * (0.25 + 0.75 * ramp.clamp(0.0, 1.0)) * fx.abs()
    }

    /* Rear axle force fx (N, + drive, − engine braking) split across the inside
       and outside rear wheels.  fz_rear is the axle's vertical load, dfz its
       lateral transfer to the outside wheel, fy the simultaneous lateral force
       the axle carries (shared by wheel grip).  */
    fn rear_split(&self, setup: &MechanicalSetup, fz_rear: f64, dfz: f64, fy: f64, fx: f64) -> RearSplit {
        let half = 0.5 * fz_rear.max(0.0);
        let d = dfz.clamp(-half, half);
        let cap = (self.tyre_fy(half - d), self.tyre_fy(half + d));
        let share = cap.0 / (cap.0 + cap.1).max(1e-6);
        let room = |c: f64, f: f64| (c * c - f.min(c).powi(2)).sqrt() * MAX_LONG_UTILISATION;
        let room = (room(cap.0, fy.max(0.0) * share), room(cap.1, fy.max(0.0) * (1.0 - share)));
        let lock = self.diff_lock(setup, fx);
        let fx_half = 0.5 * fx.abs();
        // Locking sends torque to the slower inside wheel (drive forward on power,
        // less braking off throttle) until the wheel taking more runs out of room.
        let (fx_in, fx_out) = if fx >= 0.0 && fx_half > room.0 {
            let fx_in = room.0;
            (fx_in, (fx - fx_in).min(fx_in + lock).min(room.1))
        } else {
            let limit = if fx >= 0.0 { room.0 } else { room.1 };
            let dt = lock.min(2.0 * (limit - fx_half)).max(0.0);
            (0.5 * (fx + dt), 0.5 * (fx - dt))
        };
        RearSplit { fx_in, fx_out, cap_in: cap.0, cap_out: cap.1 }
    }

    // Longitudinal force per axle (N) for an effective longitudinal acceleration.
    fn axle_fx(&self, setup: &MechanicalSetup, a_lon: Gs, speed_ms: f64) -> Axle<f64> {
        let p = &self.params;
        let fx = p.mass_kg * a_lon.raw().abs() * GRAVITY;
        let front = if a_lon.raw() < 0.0 {
            setup.brake_bias_front.unwrap_or_else(|| lerp(p.brake_bias_range, setup.brake_bias))
        } else if setup.is_awd && speed_ms > AWD_DEPLOY_MS {
            p.drive_front_share.max(AWD_FRONT_DRIVE_SHARE)
        } else {
            p.drive_front_share
        };
        Axle::new(fx * front, fx * (1.0 - front))
    }

    /* Drive acceleration (g) available at the exit's simultaneous lateral demand
       (ALAT_TRAC_COUPLING * a_lat_p95): smooth harmonic combination of the driven
       axle's friction-circle grip (including rear camber contact-patch factor)
       and the engine power envelope P / (m·g·v).  */
    fn traction(
        &self,
        setup: &MechanicalSetup,
        fz_front: f64,
        fz_rear: f64,
        lltd_front: f64,
        a_lat_g: f64,
        speed_ms: f64,
    ) -> f64 {
        let p = &self.params;
        let weight = p.mass_kg * GRAVITY;
        let a_lat_eff = ALAT_TRAC_COUPLING * a_lat_g.max(0.0);
        let transfer = p.mass_kg * a_lat_eff * GRAVITY * p.cg_height_m;
        let cam_r_scale = setup
            .camber_deg
            .rear
            .map_or(1.0, |c| (1.0 + 0.04 * (c + 2.0).clamp(-2.0, 2.0)).clamp(0.85, 1.15));
        let left = |fz: f64, share: f64, lateral_share: f64, track: f64, mu_scale: f64| {
            let cap = self.axle_max_fy(fz, transfer * share / track) * mu_scale;
            let fy = (lateral_share * weight * a_lat_eff).min(MAX_LONG_UTILISATION * cap);
            (cap * cap - fy * fy).max(0.0).sqrt()
        };
        let rear = if self.terms.rear_axle {
            // Full-throttle demand: the axle's grip, limited by the inside wheel and the lock.
            let dfz = transfer * (1.0 - lltd_front) / p.track_width.rear;
            let fy = (1.0 - p.static_front_weight) * weight * a_lat_eff;
            self.rear_split(setup, fz_rear, dfz, fy, self.axle_max_fy(fz_rear, dfz)).delivered() * cam_r_scale
        } else {
            left(fz_rear, 1.0 - lltd_front, 1.0 - p.static_front_weight, p.track_width.rear, cam_r_scale)
        };
        let front = left(fz_front, lltd_front, p.static_front_weight, p.track_width.front, 1.0);
        let drive_front = if setup.is_awd && speed_ms > AWD_DEPLOY_MS {
            p.drive_front_share.max(AWD_FRONT_DRIVE_SHARE)
        } else {
            p.drive_front_share
        };
        let drive = if drive_front > 0.0 {
            (rear / (1.0 - drive_front)).min(front / drive_front)
        } else {
            rear
        };
        let a_tyre = drive / weight;
        let a_power = (p.power_kw * 1000.0) / (weight * speed_ms.max(15.0));
        let a_comb = ((1.0 / a_tyre.max(0.1)).powi(2) + (1.0 / a_power.max(0.1)).powi(2)).powf(-0.5);
        TRACTION_UTILISATION * a_comb
    }

    // More TC intervention cuts drive at the rear on exit: less power oversteer.
    fn tc_understeer(&self, setup: &MechanicalSetup, state: CornerState) -> f64 {
        if !self.terms.tc || state.phase != CornerPhase::Exit {
            return 0.0;
        }
        let p = &self.params;
        let tc = setup.tc;
        (state.wheelspin.max(0.0) / TC_WHEELSPIN_REF).min(2.0)
            * (p.tc_map_gain_deg * (tc.map - 0.5)
                + p.tc_cut_gain_deg * (tc.cut - 0.5)
                + p.tc_slip_gain_deg * (tc.slip - 0.5))
    }

    fn diff_understeer(&self, setup: &MechanicalSetup, phase: CornerPhase) -> f64 {
        if !self.terms.diff || self.terms.rear_axle {
            return 0.0;
        }
        let g = self.params.diff_gain_deg;
        let pre = setup.diff_preload_nm.map_or(setup.diff_preload - 0.5, |nm| (nm - 60.0) / 100.0);
        let coast = setup.diff_coast - 0.5;
        let power = setup.diff_power - 0.5;
        match phase {
            CornerPhase::Braking => 0.0,
            CornerPhase::Entry => g * (0.65 * coast + 0.55 * pre),
            CornerPhase::Mid => g * 0.80 * pre,
            CornerPhase::Exit => g * (0.60 * power + 0.25 * pre),
        }
    }

    // Phase-orthogonal toe balance: front toe-in adds entry push (toe-out sharpens
    // turn-in); rear toe-in stabilizes mid-corner and exit slides.
    fn toe_understeer(setup: &MechanicalSetup, phase: CornerPhase) -> f64 {
        let tf = setup.toe.front - 0.5;
        let tr = setup.toe.rear - 0.5;
        match phase {
            CornerPhase::Braking => 0.0,
            CornerPhase::Entry => TOE_GAIN_DEG * (0.9 * tf + 0.15 * tr),
            CornerPhase::Mid => TOE_GAIN_DEG * (0.25 * tf + 0.45 * tr),
            CornerPhase::Exit => TOE_GAIN_DEG * (0.10 * tf + 0.95 * tr),
        }
    }

    // Trail-braking balance shift from brake bias: more front bias consumes front
    // grip earlier (+ entry understeer); more rear bias frees the front to rotate.
    fn brake_bias_understeer(&self, setup: &MechanicalSetup, state: CornerState) -> f64 {
        if !self.terms.friction_circle || state.phase != CornerPhase::Entry {
            return 0.0;
        }
        let brk = (-state.a_lon.raw()).clamp(0.2, 1.4);
        let bb_delta = setup.brake_bias_front.map_or(setup.brake_bias - 0.5, |f| (f - 0.51) * 10.0);
        self.params.brake_bias_gain_deg * brk * bb_delta
    }

    // Slow-damper transient weight-transfer coupling: softer front bump / rear
    // rebound lets the nose load faster on turn-in (- entry push); softer rear
    // bump / front rebound lets the rear squat faster on throttle (+ exit stability).
    fn damper_pitch_understeer(&self, setup: &MechanicalSetup, phase: CornerPhase) -> f64 {
        if !self.terms.damper_pitch {
            return 0.0;
        }
        let g = self.params.damper_pitch_gain_deg;
        let sbf = setup.slow_bump.front - 0.5;
        let sbr = setup.slow_bump.rear - 0.5;
        let srf = setup.slow_rebound.front - 0.5;
        let srr = setup.slow_rebound.rear - 0.5;
        match phase {
            CornerPhase::Entry => g * (0.6 * sbf + 0.4 * srr),
            CornerPhase::Exit => g * (-0.6 * sbr - 0.4 * srf),
            CornerPhase::Braking | CornerPhase::Mid => 0.0,
        }
    }

    // Dynamic rake coordinate including front/rear differential heave compression
    // under aerodynamic downforce and longitudinal pitch load.
    fn dynamic_rake_coord(&self, setup: &MechanicalSetup, downforce: f64, weight: f64, a_lon: Gs) -> f64 {
        let rk_static = setup_rake_coord(setup);
        if !self.terms.heave_pitch {
            return rk_static;
        }
        let p = &self.params;
        let k_spr_f = self.spring_stiffness(p.spring_roll_range.front, setup.spring.front, setup.spring_n_mm.front);
        let k_spr_r = self.spring_stiffness(p.spring_roll_range.rear, setup.spring.rear, setup.spring_n_mm.rear);
        let k_ref_spr_f = 0.5 * (p.spring_roll_range.front.0 + p.spring_roll_range.front.1);
        let k_ref_spr_r = 0.5 * (p.spring_roll_range.rear.0 + p.spring_roll_range.rear.1);
        let k_3rd_f = setup.third_spring.front.map_or(0.0, |f| THIRD_SPRING_HEAVE_WEIGHT * (0.4 + f));
        let k_3rd_r = setup.third_spring.rear.map_or(0.0, |f| THIRD_SPRING_HEAVE_WEIGHT * (0.4 + f));
        let k_ref_f = k_ref_spr_f + if setup.third_spring.front.is_some() { THIRD_SPRING_HEAVE_WEIGHT * 0.9 } else { 0.0 };
        let k_ref_r = k_ref_spr_r + if setup.third_spring.rear.is_some() { THIRD_SPRING_HEAVE_WEIGHT * 0.9 } else { 0.0 };
        let df_norm = downforce / weight.max(1.0);
        let f_long_norm = a_lon.raw() * p.cg_height_m / p.wheelbase_m.max(0.5);
        let fv_f = df_norm * p.aero_front_base - 0.5 * f_long_norm;
        let fv_r = df_norm * (1.0 - p.aero_front_base) + 0.5 * f_long_norm;
        // Positive d_dz_f drops the nose (more rake); positive d_dz_r squats the rear (less rake).
        let d_dz_f = fv_f * (1.0 / (k_spr_f + k_3rd_f) - 1.0 / k_ref_f);
        let d_dz_r = fv_r * (1.0 / (k_spr_r + k_3rd_r) - 1.0 / k_ref_r);
        rk_static + p.heave_pitch_gain * (d_dz_f - d_dz_r) * 10.0
    }

    pub fn drag_factor(&self, setup: &MechanicalSetup) -> f64 {
        let p = &self.params;
        let rake = setup_rake_coord(setup);
        (1.0 + p.aero_drag_wing_span * (setup.wing - 0.5)
            + p.aero_drag_front_wing_span * (setup.front_wing - 0.5)
            + p.aero_drag_rake_gain * rake)
            .max(0.5)
    }
}

impl MechanicalModel for QssModel {
    fn drag_ratio(&self, cand: &MechanicalSetup, base: &MechanicalSetup) -> f64 {
        self.drag_factor(cand) / self.drag_factor(base).max(1e-6)
    }

    fn evaluate(&self, setup: &MechanicalSetup, state: CornerState) -> CornerPrediction {
        let p = &self.params;
        let v = state.speed.raw().max(0.0);
        let weight = p.mass_kg * GRAVITY;

        let wing_factor = 1.0 + p.aero_wing_span * (setup.wing - 0.5);
        let downforce = p.aero_cl_a * wing_factor * v * v;
        let aero_front = if self.terms.aero_balance {
            let rake = self.dynamic_rake_coord(setup, downforce, weight, state.a_lon);
            // Rear wing shifts aero rearward (aero_wing_balance_gain < 0);
            // front wing shifts aero forward with the opposite sign.
            (p.aero_front_base
                + p.aero_rake_gain * rake
                + p.aero_wing_balance_gain * (setup.wing - 0.5)
                - p.aero_wing_balance_gain * (setup.front_wing - 0.5))
                .clamp(0.25, 0.70)
        } else {
            p.aero_front_base
        };

        let fz_front_static_aero = (weight * p.static_front_weight + downforce * aero_front).max(0.0);
        let fz_rear_static_aero = (weight * (1.0 - p.static_front_weight) + downforce * (1.0 - aero_front)).max(0.0);
        let bumpstop = self.bumpstop_engagement(setup, state);
        let lltd_front = self.lltd_with_bumpstops(setup, bumpstop);
        let combined = self.terms.friction_circle && state.phase != CornerPhase::Braking;
        let fy_rear_demand = (1.0 - p.static_front_weight) * weight * ALAT_TRAC_COUPLING * state.a_lat.raw().max(0.0);

        // Longitudinal use of each axle is capped below its capacity: the driver
        // stayed on the road, so a model that underestimates grip must not
        // collapse lateral capacity to zero.
        let lateral_left = |cap: f64, fx: f64| -> f64 {
            let used = if cap > 0.0 { (fx / cap).min(MAX_LONG_UTILISATION) } else { 0.0 };
            cap * (1.0 - used * used).sqrt()
        };

        // Steady-state yaw equilibrium: Fy_f = w_f * m * a_y, Fy_r = (1 - w_f) * m * a_y.
        let solve_equilibrium = |a_lon_eff: Gs| -> (f64, f64, f64, f64) {
            let long_transfer = if self.terms.longitudinal_transfer {
                weight * a_lon_eff.raw() * p.cg_height_m / p.wheelbase_m.max(0.5)
            } else {
                0.0
            };
            let fz_front = (fz_front_static_aero - long_transfer).max(0.0);
            let fz_rear = (fz_rear_static_aero + long_transfer).max(0.0);
            let vertical_front = fz_front / (fz_front + fz_rear).max(1e-6);
            let fx = if combined { self.axle_fx(setup, a_lon_eff, v) } else { Axle::new(0.0, 0.0) };
            // Rear axle force through the diff: drive on power, engine braking off it.
            let rear_force = (self.terms.rear_axle && state.phase != CornerPhase::Braking).then(|| match state.phase {
                CornerPhase::Entry => -p.engine_brake_g * weight * (1.0 - p.drive_front_share),
                _ => if a_lon_eff.raw() > 0.0 { fx.rear } else { 0.0 },
            });
            let mut ay_g = 1.2;
            let mut cap_f = 1.2;
            let mut cap_r = 1.2;
            for _ in 0..8 {
                let total_lat_transfer = p.mass_kg * (ay_g * GRAVITY) * p.cg_height_m;
                let dfz_f = (total_lat_transfer * lltd_front) / p.track_width.front;
                let dfz_r = (total_lat_transfer * (1.0 - lltd_front)) / p.track_width.rear;

                let (fy_f, fy_r) = match rear_force {
                    Some(fx_rear) => {
                        let split = self.rear_split(setup, fz_rear, dfz_r, fy_rear_demand, fx_rear);
                        let mz = split.yaw_moment(p.track_width.rear) / p.wheelbase_m.max(0.5);
                        // Braking/turn-in keeps its brake share on the rear friction circle.
                        let fy_r = if fx_rear < 0.0 { lateral_left(self.axle_max_fy(fz_rear, dfz_r), fx.rear) } else { split.lateral() };
                        (lateral_left(self.axle_max_fy(fz_front, dfz_f), fx.front) + mz, fy_r - mz)
                    }
                    None => (
                        lateral_left(self.axle_max_fy(fz_front, dfz_f), fx.front),
                        lateral_left(self.axle_max_fy(fz_rear, dfz_r), fx.rear),
                    ),
                };
                cap_f = fy_f / (weight * p.static_front_weight);
                cap_r = fy_r / (weight * (1.0 - p.static_front_weight));
                ay_g = 0.5 * ay_g + 0.5 * smooth_min(cap_f, cap_r, SMOOTH_MIN_K);
            }
            (ay_g, cap_f, cap_r, vertical_front)
        };

        let (ay_g, _, _, vertical_front) = solve_equilibrium(Gs::new(p.alon_lat_coupling * state.a_lon.raw()));
        let (_, cap_f, cap_r, _) = solve_equilibrium(Gs::new(p.alon_ua_coupling * state.a_lon.raw()));

        let fast_bump_grip = if self.terms.fast_bump {
            -p.fast_bump_grip_gain * (0.5 * (setup.fast_bump.front + setup.fast_bump.rear) - 0.5)
        } else {
            0.0
        };
        let toe_scrub = TOE_SCRUB_G
            * ((setup.toe.front - 0.5).powi(2) + (setup.toe.rear - 0.5).powi(2));
        let bumpstop_loss = BUMPSTOP_GRIP_LOSS_G
            * ((bumpstop.front - BUMPSTOP_FREE_SHARE).max(0.0) + (bumpstop.rear - BUMPSTOP_FREE_SHARE).max(0.0));
        let max_lat_g = Gs::new((ay_g + fast_bump_grip - toe_scrub - bumpstop_loss).max(0.0));

        // Evaluate exit traction on static + aero vertical loads rather than
        // circularly feeding noisy measured a_lon back into rear vertical load.
        let traction_g = Gs::new(self.traction(
            setup,
            fz_front_static_aero,
            fz_rear_static_aero,
            lltd_front,
            state.a_lat.raw(),
            v,
        ));

        // Straight-line braking sits before turn-in with near-zero lateral demand
        // and near-zero kinematic understeer angle.
        if state.phase == CornerPhase::Braking {
            return CornerPrediction {
                max_lat_g,
                traction_g,
                understeer: Degrees::ZERO,
                lltd_front,
                vertical_front,
            };
        }

        let imbalance = (cap_r - cap_f) / (cap_r + cap_f).max(1e-6);
        let understeer = Degrees::new(
            p.understeer_gain_deg * imbalance
                + self.diff_understeer(setup, state.phase)
                + self.tc_understeer(setup, state)
                + Self::toe_understeer(setup, state.phase)
                + self.damper_pitch_understeer(setup, state.phase)
                + self.brake_bias_understeer(setup, state),
        );

        CornerPrediction {
            max_lat_g,
            traction_g,
            understeer,
            lltd_front,
            vertical_front,
        }
    }
}

// Log-sum-exp smooth minimum matching min(a, b) asymptotically while keeping
// derivatives smooth across balanced-axle transitions.
#[inline]
fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    let m = a.min(b);
    m - (((-k * (a - m)).exp() + (-k * (b - m)).exp()).ln() - std::f64::consts::LN_2) / k
}

// Dimensionless rake coordinate: physical (rear - front - 20 mm) / 30 mm when
// length labels are available, else normalised ride_height.rear - ride_height.front.
#[inline]
fn setup_rake_coord(setup: &MechanicalSetup) -> f64 {
    setup
        .rake_mm()
        .map_or(setup.ride_height.rear - setup.ride_height.front, |rk| (rk - RAKE_REF_MM) / RAKE_SPAN_MM)
}

// Spring travel scaling ratio k_ref / k_cand: exact from parsed N/mm rates when
// available on both setups, else exp(-beta * (spr_cand - spr_ref)).
#[inline]
fn spring_travel_ratio(
    k_ref_n_mm: Option<f64>,
    k_cand_n_mm: Option<f64>,
    spr_ref_frac: f64,
    spr_cand_frac: f64,
    beta: f64,
) -> f64 {
    match (k_ref_n_mm, k_cand_n_mm) {
        (Some(kr), Some(kc)) if kr > 1.0 && kc > 1.0 => (kr / kc).clamp(0.4, 2.5),
        _ => (-beta * (spr_cand_frac - spr_ref_frac)).exp(),
    }
}

#[inline]
pub(crate) fn lerp((lo, hi): (f64, f64), t: f64) -> f64 {
    lo + (hi - lo) * t.clamp(0.0, 1.0)
}
