/* Mechanical setup search inside the driver's balance band.
   Predictions are anchored on the stint: per cell, predicted = measured +
   (model(candidate) − model(stint setup as driven)), both evaluated at the stint's own
   apex speed and measured a_lon, so the driver's pedal habits cancel in the
   delta instead of being baked into the candidate.

   Cells are weighted by the time the stint spent in them.  Ranking is
   lexicographic: first the time-weighted band excess (distance outside the
   target band, in tolerances), then pace: the share of cornering time saved,
   Σ time_share · Δv/v with Δv/v = ½ Δa_lat/a_lat (v² = a·R on the same line),
   less a small cost per click moved.  Local search walks single- and two-click moves from the
   stint's setup within each Dim's reach.  The pace hint walks on from the
   proposal the same way, gated by everything but balance and ranked by time
   saved less a cost per click of its own, so it lists only moves that add
   time beyond the proposal.

   Gates reject candidates and are counted on every result, so a broken gate
   shows as a rejection count rather than an empty "already optimal" answer:
     Balance         raises the time-weighted band excess above the unmoved
                     setup's, in total or over the cells a moved feel slider
                     covers (what the driver asked for is never traded away
                     for other cells; single cells may trade, as a per-cell
                     gate deadlocks on cross-talk)
     Undrivable      repeats, as far or further, a move of a stint flagged undrivable
     KerbStiffening  stiffens a bar or spring while kerbs are flagged unstable
     Countersteer    (proposal, switchable) adds rotation in a cell where the stint
                     already countersteered, unless the driver asked for rotation there  */

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::chassis::{BalanceCell, CornerPhase, SpeedBand};
use crate::metrics::balance::CellStats;
use crate::metrics::summary::StintSummary;
use crate::opt::space::{Candidate, DimKind, Space};
use crate::opt::target::{BalanceTarget, CellTarget, FeelAxis};
use crate::physics::{CornerState, MechanicalModel, TC_WHEELSPIN_REF};
use crate::setup::CarSetup;
use crate::units::{Degrees, Gs, MetersPerSec};

// Minimum passes for a cell to enter the live solver (lower than validation's
// MIN_CELL_PASSES so tracks with 1-2 fast corners keep high-speed cells on 2-lap stints).
const MIN_SOLVER_PASSES: usize = 2;
// Share of cornering time a click must save to be worth moving.
const CHANGE_COST: f64 = 0.0003;
// Extra sparsity cost per distinct setting touched so the solver picks the
// highest-leverage phase-matched levers instead of scattering clicks across
// every overlapping knob.
const DIM_COST: f64 = 0.003;
// Extra reluctance on static toe alignment so the solver fixes balance with
// primary chassis levers (ARBs, springs, aero, diff, brake bias) first rather
// than tweaking toe on every stint.
const TOE_EXTRA_DIM_COST: f64 = 0.018;
// Cornering-time equivalent of one tolerance of weighted band excess.
// Large enough that out-of-band low-time-share cells (e.g. high-speed corners)
// overcome DIM_COST while inside-band pace optimization stays unchanged.
const EXCESS_WEIGHT: f64 = 1.0;
// Effective share of terminal-speed gain (v ∝ CdA^(-1/3)) realised across
// full-throttle straights (acceleration phase + terminal cruise).
const STRAIGHT_V_EFF: f64 = 0.55;
// Exit-drive pace loss per unit normalised TC increase at TC_WHEELSPIN_REF so
// raising TC carries a real power-cut cost instead of acting as a free crutch.
const TC_EXIT_PACE_COST: f64 = 0.04;
// Maximum distinct settings moved in a single proposal so the solver makes
// gentle, track-testable steps rather than over-shooting into oversteer.
const MAX_PROPOSAL_DIMS: usize = 4;
// Extra dim allowance when the driver moves multiple opposing feel sliders.
const MAX_MULTI_SLIDER_DIMS: usize = 5;
const MAX_STEPS: usize = 25;
pub const HINT_MIN: f64 = 0.003;
pub const COUNTERSTEER_S_PER_PASS: f64 = 0.05;
// Minimum per-pass front-tyre saturation duration before treating a clean
// front-limited cell as actively pushing (above the ~0.19s LMU median).
pub const FRONT_PUSH_S_PER_PASS: f64 = 0.25;
// Minimum extra rotation (deg) on a sliding cell before Gate::Countersteer
// blocks a candidate, so tiny cross-talk does not veto entry-focused moves.
const COUNTERSTEER_MARGIN_DEG: f64 = 0.015;
// Extra stability (+ua deg) demanded on a cell with active slides when
// countersteer_guard is on and the driver did not ask for rotation there.
const SLIDE_FLOOR_DEG: f64 = 0.05;
const SLIDE_GAIN_DEG_PER_S: f64 = 1.25;
const SLIDE_MAX_DEG: f64 = 0.30;
// Extra rotation (-ua deg) demanded on a cell with sustained, clean front tyre
// push when kinematic ua sits inside or below the class window.
const PUSH_FLOOR_DEG: f64 = 0.05;
const PUSH_GAIN_DEG_PER_S: f64 = 1.00;
const PUSH_MAX_DEG: f64 = 0.18;

// Cost of moving from `from` to `to`: per click, per setting touched, plus
// alignment reluctance on static toe dims.
fn move_cost(from: &[i32], to: &[i32], toe_mask: u32) -> f64 {
    let mut clicks = 0i32;
    let mut dims = 0.0;
    let mut toe_dims = 0.0;
    for (i, (a, b)) in from.iter().zip(to).enumerate() {
        if a != b {
            clicks += (a - b).abs();
            dims += 1.0;
            if (toe_mask & (1 << i)) != 0 {
                toe_dims += 1.0;
            }
        }
    }
    CHANGE_COST * f64::from(clicks) + DIM_COST * dims + TOE_EXTRA_DIM_COST * toe_dims
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Gate {
    Balance,
    Undrivable,
    KerbStiffening,
    Countersteer,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AeroTrim {
    #[default]
    Keep,
    LowWing,
    MidWing,
    HighWing,
}

#[derive(Debug, Clone, Default)]
pub struct DriverFlags {
    pub kerbs_unstable: bool,
    pub lockups: bool,
    pub aero_trim: AeroTrim,
    // Setup of a stint the driver could not drive.
    pub undrivable: Option<CarSetup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toggles {
    pub countersteer_guard: bool,
}

impl Default for Toggles {
    fn default() -> Self {
        Self { countersteer_guard: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CellPrediction {
    pub cell: BalanceCell,
    // Share of cornering passes.
    pub weight: f64,
    pub measured_ua: Degrees,
    pub predicted_ua: Degrees,
    pub measured_lat: Gs,
    pub predicted_lat: Gs,
    // The cell's apex speed as driven.
    pub v_min: MetersPerSec,
    pub target: Option<CellTarget>,
    pub countersteer_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub kind: DimKind,
    pub from: i32,
    pub to: i32,
    // The cell this change alone moves most, and by how much.
    pub strongest: Option<(BalanceCell, Degrees, Gs)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluated {
    pub candidate: Candidate,
    pub cells: Vec<CellPrediction>,
    pub band_excess: f64,
    // Share of cornering-equivalent time saved against the stint as driven
    // (corners + straights), less the cost of the moves.
    pub pace: f64,
    // The same before move costs.
    #[serde(default)]
    pub time_saved: f64,
    // Predicted top-speed change (km/h) from aerodynamic drag delta, when v_max is measured.
    #[serde(default)]
    pub v_max_delta_kmh: Option<f64>,
    pub clicks: i32,
    pub failed: Vec<Gate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Changed,
    AlreadyBest,
    AllRejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaceHint {
    pub changes: Vec<Change>,
    // Further share of cornering time saved.
    pub extra_time: f64,
    // Cells the hint would take outside the band: (cell, predicted − centre).
    pub leaves_band: Vec<(BalanceCell, Degrees)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchStage {
    Loading,
    Balance,
    Hint,
    Dampers,
    Labels,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SearchProgress {
    pub stage: SearchStage,
    pub step: usize,
    pub max_steps: usize,
    pub candidates: usize,
    // Overall proposal pipeline progress in [0.0, 1.0].
    pub fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Solution {
    pub outcome: Outcome,
    pub changes: Vec<Change>,
    pub base: Evaluated,
    pub chosen: Evaluated,
    pub candidates: usize,
    pub rejected: BTreeMap<Gate, usize>,
    pub hint: Option<PaceHint>,
}

pub struct Solver<'a, M: MechanicalModel> {
    pub model: &'a M,
    pub space: &'a Space,
    pub cells: &'a [CellStats],
    pub summary: &'a StintSummary,
    pub target: &'a BalanceTarget,
    pub flags: &'a DriverFlags,
    pub toggles: Toggles,
}

const MAX_DIMS: usize = DimKind::ALL.len();
type CandKey = [i32; MAX_DIMS];

const GATE_BALANCE: u8 = 1 << 0;
const GATE_UNDRIVABLE: u8 = 1 << 1;
const GATE_KERB: u8 = 1 << 2;
const GATE_COUNTERSTEER: u8 = 1 << 3;
const GATES: [(u8, Gate); 4] = [
    (GATE_BALANCE, Gate::Balance),
    (GATE_UNDRIVABLE, Gate::Undrivable),
    (GATE_KERB, Gate::KerbStiffening),
    (GATE_COUNTERSTEER, Gate::Countersteer),
];

#[inline]
fn cand_key(cand: &[i32]) -> CandKey {
    let mut k = [0; MAX_DIMS];
    k[..cand.len()].copy_from_slice(cand);
    k
}

#[derive(Clone, Copy)]
struct PreparedCell {
    cell: BalanceCell,
    state: CornerState,
    weight: f64,
    measured_ua: Degrees,
    measured_lat: Gs,
    v_min: MetersPerSec,
    countersteer_s: f64,
    tc_s: f64,
    p0_ua: Degrees,
    p0_lat: Gs,
    p0_traction: Gs,
    target: Option<CellTarget>,
    axis_mask: u8,
    guard_countersteer: bool,
}

struct SolveCtx {
    base_idx: Candidate,
    driven_mv: crate::setup::MechanicalSetup,
    cells: Vec<PreparedCell>,
    cornering: f64,
    straight_weight: f64,
    asked_axes_mask: u8,
    base_excess_all: f64,
    base_excess_axis: [f64; 3],
    undrivable_steps: Vec<Option<i32>>,
    tc_mask: u32,
    toe_mask: u32,
    rear_roll_mask: u32,
    prefer_front_arb_soften: bool,
    forbid_stiff_rear_roll: bool,
    front_spring_idx: Option<usize>,
    rear_spring_idx: Option<usize>,
    front_rh_idx: Option<usize>,
    rear_rh_idx: Option<usize>,
    front_on_stops: bool,
    rear_on_stops: bool,
}

impl SolveCtx {
    #[inline]
    fn violates_bumpstop_guard(&self, cand: &[i32]) -> bool {
        (self.front_on_stops
            && (self.front_spring_idx.is_some_and(|i| cand[i] < self.base_idx[i])
                || self.front_rh_idx.is_some_and(|i| cand[i] < self.base_idx[i])))
            || (self.rear_on_stops
                && (self.rear_spring_idx.is_some_and(|i| cand[i] < self.base_idx[i])
                    || self.rear_rh_idx.is_some_and(|i| cand[i] < self.base_idx[i])))
    }
}

#[derive(Clone, Copy)]
struct FastEval {
    band_excess: f64,
    pace: f64,
    time_saved: f64,
    v_max_delta_kmh: Option<f64>,
    clicks: i32,
    failed_mask: u8,
    cs_deficit: f64,
}

impl FastEval {
    #[inline]
    fn score(self) -> f64 {
        self.pace - EXCESS_WEIGHT * self.band_excess
    }

    #[inline]
    fn better_than(self, other: Self) -> bool {
        self.score() > other.score() + 1e-9
    }
}

impl<M: MechanicalModel> Solver<'_, M> {
    fn prepare(&self) -> SolveCtx {
        let base_idx = self.space.base();
        let driven_mv = self.space.driven_mechanical();
        let usable: Vec<&CellStats> = self.cells.iter().filter(|c| c.passes >= MIN_SOLVER_PASSES).collect();
        let total: f64 = usable.iter().map(|c| c.time_s.raw()).sum::<f64>().max(1e-9);
        let corner_s: f64 = usable.iter().filter(|c| c.cell.phase != CornerPhase::Braking).map(|c| c.time_s.raw()).sum();
        let cells: Vec<PreparedCell> = usable
            .into_iter()
            .map(|c| {
                let state = CornerState::of_cell(c).anchored_on(&driven_mv);
                let p0 = self.model.evaluate(&driven_mv, state);
                let mut slider_shift = 0.0;
                for &axis in &FeelAxis::ALL {
                    slider_shift += axis.weight(c.cell) * self.target.sliders.get(axis).raw();
                }
                let mut axis_mask = 0u8;
                for (k, &axis) in FeelAxis::ALL.iter().enumerate() {
                    let w = axis.weight(c.cell);
                    let v = self.target.sliders.get(axis).raw();
                    // When opposing sliders overlap on a cell (e.g. Fast looser vs
                    // Rear safer on Mid/High), only guard cells whose net shift
                    // still agrees in sign with this axis's request.
                    if w > 0.0 && (v.abs() <= 1e-9 || slider_shift * v > 1e-9) {
                        axis_mask |= 1 << k;
                    }
                }
                let asked_rotation = slider_shift < -1e-9;
                let asked_stability = slider_shift > 1e-9;
                let guard_countersteer = self.toggles.countersteer_guard
                    && c.countersteer_s.raw() > COUNTERSTEER_S_PER_PASS
                    && !asked_rotation;
                // On corner exit, heavy yaw overshoot or TC wheelspin with negative
                // limit bias means the rear is already traction/stability-limited even
                // when kinematic ua reads high positive.
                let exit_rear_limited = c.cell.phase == CornerPhase::Exit
                    && self.toggles.countersteer_guard
                    && !asked_rotation
                    && (c.countersteer_s.raw() > 0.03
                        || c.yaw_overshoot_s.raw() > 0.08
                        || (c.limit_bias().raw() < -0.05 && c.tc_s.raw() > 0.20));
                let mut target = self.target.get(c.cell).copied();
                // Violent slides carry high ua variance and are downweighted by
                // pooled_mean, so countersteer_s can be severe while ua still looks
                // on-target; raise the effective floor so the solver actively stabilizes.
                if guard_countersteer {
                    if let Some(t) = target.as_mut() {
                        let extra = (SLIDE_FLOOR_DEG
                            + SLIDE_GAIN_DEG_PER_S * (c.countersteer_s.raw() - COUNTERSTEER_S_PER_PASS))
                            .min(SLIDE_MAX_DEG);
                        t.centre = Degrees::new(t.centre.raw().max(c.ua.raw() + t.tolerance.raw() + extra));
                    }
                } else if exit_rear_limited {
                    if let Some(t) = target.as_mut() {
                        t.centre = Degrees::new(t.centre.raw().max(c.ua.raw() - t.tolerance.raw()));
                    }
                } else if c.cell.phase != CornerPhase::Braking
                    && c.front_push_s.raw() > FRONT_PUSH_S_PER_PASS
                    && c.countersteer_s.raw() < 0.02
                    && c.yaw_overshoot_s.raw() < 0.04
                    && c.limit_bias().raw() > 0.50
                    && c.bumpstop_share().front < 0.25
                    && !asked_stability
                {
                    // Sustained, clean front tyre saturation means the front is pushing
                    // even if kinematic ua sits inside or below the class window.
                    if let Some(t) = target.as_mut() {
                        let extra = (PUSH_FLOOR_DEG
                            + PUSH_GAIN_DEG_PER_S * (c.front_push_s.raw() - FRONT_PUSH_S_PER_PASS))
                            .min(PUSH_MAX_DEG);
                        t.centre = Degrees::new(t.centre.raw().min(c.ua.raw() - t.tolerance.raw() - extra));
                    }
                }
                PreparedCell {
                    cell: c.cell,
                    state,
                    weight: c.time_s.raw() / total,
                    measured_ua: c.ua,
                    measured_lat: c.a_lat_p95,
                    v_min: c.v_min,
                    countersteer_s: c.countersteer_s.raw(),
                    tc_s: c.tc_s.raw(),
                    p0_ua: p0.understeer,
                    p0_lat: p0.max_lat_g,
                    p0_traction: p0.traction_g,
                    target,
                    axis_mask,
                    guard_countersteer,
                }
            })
            .collect();
        let cornering: f64 = cells.iter().filter(|p| p.cell.phase != CornerPhase::Braking).map(|p| p.weight).sum::<f64>().max(1e-9);
        let straight_weight = match (self.summary.straight_time_s, self.summary.flying_laps) {
            (Some(st), laps) if laps > 0 => {
                let corner_per_lap = (corner_s / laps as f64).max(10.0);
                (st / corner_per_lap).clamp(0.15, 2.5)
            }
            _ => 0.5,
        };
        let mut asked_axes_mask = 0u8;
        for (k, &axis) in FeelAxis::ALL.iter().enumerate() {
            if self.target.sliders.get(axis).raw().abs() > 1e-9 {
                asked_axes_mask |= 1 << k;
            }
        }
        // When fast corners are already net oversteery and the driver did not ask
        // for a looser fast end, forbid trading high-speed stability away for
        // slow-corner understeer (or rear-wing drag savings).
        let (mut high_os, mut high_us) = (0.0, 0.0);
        for c in &cells {
            if c.cell.band == SpeedBand::High {
                if let Some(t) = c.target {
                    let wx = c.weight * t.excess(c.measured_ua);
                    if wx > 0.0 {
                        if c.measured_ua < t.centre {
                            high_os += wx;
                        } else {
                            high_us += wx;
                        }
                    }
                }
            }
        }
        if high_os > high_us && self.target.sliders.fast.raw() >= -1e-9 {
            asked_axes_mask |= 1 << 2; // FeelAxis::Fast
        }
        let undrivable_steps = match &self.flags.undrivable {
            Some(bad) => self
                .space
                .dims
                .iter()
                .map(|d| {
                    let keys = d.kind.keys();
                    let mut sum = 0.0;
                    for k in keys {
                        sum += f64::from(bad.params.get(*k)?.value);
                    }
                    let bad_idx = (sum / keys.len() as f64).round() as i32;
                    let step = bad_idx - d.base;
                    (step != 0).then_some(step)
                })
                .collect(),
            None => Vec::new(),
        };
        let mut tc_mask = 0u32;
        let mut toe_mask = 0u32;
        let mut rear_roll_mask = 0u32;
        let mut front_arb_can_soften = false;
        let mut front_spring_idx = None;
        let mut rear_spring_idx = None;
        let mut front_rh_idx = None;
        let mut rear_rh_idx = None;
        for (i, d) in self.space.dims.iter().enumerate() {
            match d.kind {
                DimKind::TcMap | DimKind::TcCut | DimKind::TcSlip => tc_mask |= 1 << i,
                DimKind::ToeFront | DimKind::ToeRear => toe_mask |= 1 << i,
                DimKind::ArbFront => front_arb_can_soften = d.base > d.lo,
                DimKind::ArbRear => rear_roll_mask |= 1 << i,
                DimKind::SpringFront => front_spring_idx = Some(i),
                DimKind::SpringRear => {
                    rear_spring_idx = Some(i);
                    rear_roll_mask |= 1 << i;
                }
                DimKind::RideHeightFront => front_rh_idx = Some(i),
                DimKind::RideHeightRear => rear_rh_idx = Some(i),
                _ => {}
            }
        }
        let exit_loose = self.cells.iter().filter(|c| c.passes >= MIN_SOLVER_PASSES).any(|c| {
            c.cell.phase == CornerPhase::Exit
                && (c.countersteer_s.raw() > 0.02
                    || c.yaw_overshoot_s.raw() > 0.04
                    || c.tc_s.raw() > 0.15
                    || c.limit_bias().raw() < 0.05)
        });
        let asked_looser_rear = self.target.sliders.rear.raw() < -1e-9;
        // Stiffening rear ARB/springs unloads the inside driven tyre on power and
        // produces entry-push / exit-snap balance; block it whenever exits show
        // rear-limit activity or the driver asked for a safer rear, and prefer
        // softening front ARB first while it still has clicks left.
        let forbid_stiff_rear_roll = self.target.sliders.rear.raw() > 1e-9
            || (self.toggles.countersteer_guard
                && !asked_looser_rear
                && (exit_loose || cells.iter().any(|c| c.cell.phase == CornerPhase::Exit && c.guard_countersteer)));
        let prefer_front_arb_soften = !asked_looser_rear && front_arb_can_soften;
        let front_on_stops = self.summary.corner_bumpstop.front >= 0.08
            || cells.iter().any(|c| c.state.bumpstop_share.front >= 0.25);
        let rear_on_stops = self.summary.corner_bumpstop.rear >= 0.08
            || cells.iter().any(|c| c.state.bumpstop_share.rear >= 0.25);
        let mut ctx = SolveCtx {
            base_idx,
            driven_mv,
            cells,
            cornering,
            straight_weight,
            asked_axes_mask,
            base_excess_all: 0.0,
            base_excess_axis: [0.0; 3],
            undrivable_steps,
            tc_mask,
            toe_mask,
            rear_roll_mask,
            prefer_front_arb_soften,
            forbid_stiff_rear_roll,
            front_spring_idx,
            rear_spring_idx,
            front_rh_idx,
            rear_rh_idx,
            front_on_stops,
            rear_on_stops,
        };
        let (base_eval, _) = self.eval_inner(&ctx, &ctx.base_idx, false);
        let mut driven_axis = [0.0; 3];
        for c in &ctx.cells {
            if let Some(t) = c.target {
                let wx = c.weight * t.excess(c.measured_ua);
                for (k, acc) in driven_axis.iter_mut().enumerate() {
                    if (c.axis_mask & (1 << k)) != 0 {
                        *acc += wx;
                    }
                }
            }
        }
        ctx.base_excess_all = base_eval.band_excess;
        ctx.base_excess_axis = driven_axis;
        ctx
    }

    #[inline]
    fn eval_inner(&self, ctx: &SolveCtx, cand: &[i32], check_balance: bool) -> (FastEval, [f64; 3]) {
        let cand_mv = self.space.mechanical(cand);
        let mut band_excess = 0.0;
        let mut axis_excess = [0.0; 3];
        let mut corner_saved = 0.0;
        let mut countersteer_failed = false;
        let mut cs_deficit = 0.0_f64;
        let check_axes = ctx.asked_axes_mask != 0;

        let tc_delta = (cand_mv.tc.map - ctx.driven_mv.tc.map)
            + (cand_mv.tc.cut - ctx.driven_mv.tc.cut)
            + (cand_mv.tc.slip - ctx.driven_mv.tc.slip);
        let mut tc_pace = 0.0;

        for c in &ctx.cells {
            let p1 = self.model.evaluate(&cand_mv, c.state);
            let predicted_ua = c.measured_ua + (p1.understeer - c.p0_ua);
            let predicted_lat = c.measured_lat + (p1.max_lat_g - c.p0_lat);
            if let Some(t) = c.target {
                let wx = c.weight * t.excess(predicted_ua);
                band_excess += wx;
                if check_axes {
                    for (k, acc) in axis_excess.iter_mut().enumerate() {
                        if (c.axis_mask & (1 << k)) != 0 {
                            *acc += wx;
                        }
                    }
                }
            }
            if c.cell.phase != CornerPhase::Braking && c.measured_lat.raw() > 0.0 {
                corner_saved += c.weight / ctx.cornering * 0.5 * ((predicted_lat - c.measured_lat) / c.measured_lat);
            }
            if c.cell.phase == CornerPhase::Exit && c.p0_traction.raw() > 0.0 {
                let trac_w = if c.countersteer_s > 0.04 || c.tc_s > 0.20 { 0.50 } else { 0.25 };
                corner_saved += (c.weight / ctx.cornering) * trac_w * ((p1.traction_g - c.p0_traction) / c.p0_traction);
            }
            if c.cell.phase == CornerPhase::Exit && c.state.wheelspin > 0.0 && tc_delta.abs() > 1e-9 {
                let spin_scale = (c.state.wheelspin / TC_WHEELSPIN_REF).min(2.0);
                tc_pace -= (c.weight / ctx.cornering) * spin_scale * TC_EXIT_PACE_COST * tc_delta;
            }
            if c.guard_countersteer && predicted_ua < c.measured_ua - Degrees::new(COUNTERSTEER_MARGIN_DEG) {
                countersteer_failed = true;
                let gap = (c.measured_ua - Degrees::new(COUNTERSTEER_MARGIN_DEG) - predicted_ua).raw();
                cs_deficit = cs_deficit.max(gap);
            }
        }
        if ctx.forbid_stiff_rear_roll
            && ctx
                .base_idx
                .iter()
                .zip(cand)
                .enumerate()
                .any(|(i, (a, b))| (ctx.rear_roll_mask & (1 << i)) != 0 && b > a)
        {
            countersteer_failed = true;
        }

        let drag_ratio = self.model.drag_ratio(&cand_mv, &ctx.driven_mv);
        let v_max_frac = drag_ratio.powf(-1.0 / 3.0) - 1.0;
        let straight_pace = ctx.straight_weight * STRAIGHT_V_EFF * v_max_frac;
        let v_max_delta_kmh = self.summary.v_max_ms.map(|v| v * 3.6 * v_max_frac);
        let time_saved = corner_saved + straight_pace + tc_pace;
        let clicks: i32 = cand.iter().zip(&ctx.base_idx).map(|(a, b)| (a - b).abs()).sum();
        let pace = time_saved - move_cost(&ctx.base_idx, cand, ctx.toe_mask);

        let mut failed_mask = 0u8;
        if check_balance {
            let mut worse = band_excess > ctx.base_excess_all + 1e-9;
            if !worse && check_axes {
                for k in 0..3 {
                    if (ctx.asked_axes_mask & (1 << k)) != 0 && axis_excess[k] > ctx.base_excess_axis[k] + 1e-9 {
                        worse = true;
                        break;
                    }
                }
            }
            if worse {
                failed_mask |= GATE_BALANCE;
            }
        }
        if !ctx.undrivable_steps.is_empty()
            && self
                .space
                .dims
                .iter()
                .zip(cand)
                .zip(&ctx.undrivable_steps)
                .any(|((d, &v), step)| step.is_some_and(|s| (v - d.base) * s.signum() >= s.abs()))
        {
            failed_mask |= GATE_UNDRIVABLE;
        }
        if self.flags.kerbs_unstable
            && self.space.dims.iter().zip(cand).any(|(d, &v)| d.kind.is_roll_stiffness() && v > d.base)
        {
            failed_mask |= GATE_KERB;
        }
        if countersteer_failed {
            failed_mask |= GATE_COUNTERSTEER;
        }

        (FastEval { band_excess, pace, time_saved, v_max_delta_kmh, clicks, failed_mask, cs_deficit }, axis_excess)
    }

    fn materialize(&self, ctx: &SolveCtx, cand: &[i32], check_balance: bool) -> Evaluated {
        let (fast, _) = self.eval_inner(ctx, cand, check_balance);
        let cand_mv = self.space.mechanical(cand);
        let cells = ctx
            .cells
            .iter()
            .map(|c| {
                let p1 = self.model.evaluate(&cand_mv, c.state);
                CellPrediction {
                    cell: c.cell,
                    weight: c.weight,
                    measured_ua: c.measured_ua,
                    predicted_ua: c.measured_ua + (p1.understeer - c.p0_ua),
                    measured_lat: c.measured_lat,
                    predicted_lat: c.measured_lat + (p1.max_lat_g - c.p0_lat),
                    v_min: c.v_min,
                    target: c.target,
                    countersteer_s: c.countersteer_s,
                }
            })
            .collect();
        let failed = GATES.into_iter().filter(|(bit, _)| (fast.failed_mask & bit) != 0).map(|(_, g)| g).collect();
        Evaluated {
            candidate: cand.to_vec(),
            cells,
            band_excess: fast.band_excess,
            pace: fast.pace,
            time_saved: fast.time_saved,
            v_max_delta_kmh: fast.v_max_delta_kmh,
            clicks: fast.clicks,
            failed,
        }
    }

    /* Further pace just outside the band: a walk from the proposal over
       candidates that fail no gate but Balance, ranked by time saved less
       CHANGE_COST per click from the proposal (no DIM_COST: a hint shows how
       much pace sits outside the band, not a sparse proposal).  */
    fn pace_hint(
        &self,
        ctx: &SolveCtx,
        from_cand: &[i32],
        from_eval: FastEval,
        base_candidates: usize,
        on_progress: &mut dyn FnMut(SearchProgress),
    ) -> Option<PaceHint> {
        let n = from_cand.len();
        let gain = |e: FastEval, c: &[i32]| -> f64 {
            let clicks: i32 = from_cand.iter().zip(c).map(|(a, b)| (a - b).abs()).sum();
            e.time_saved - CHANGE_COST * f64::from(clicks)
        };
        let tc_unchanged = |c: &[i32]| {
            ctx.tc_mask == 0
                || (0..n).all(|i| (ctx.tc_mask & (1 << i)) == 0 || c[i] == from_cand[i])
        };
        let start_key = cand_key(from_cand);
        let mut seen: HashSet<CandKey> = HashSet::from([start_key]);
        let mut cur_key = start_key;
        let mut cur_eval = from_eval;
        let mut cur_gain = gain(from_eval, from_cand);
        let mut hint_candidates = 0usize;

        on_progress(SearchProgress {
            stage: SearchStage::Hint,
            step: 0,
            max_steps: MAX_STEPS,
            candidates: base_candidates,
            fraction: 0.68,
        });

        for step_idx in 0..MAX_STEPS {
            let mut best: Option<(CandKey, FastEval, f64)> = None;
            self.space.for_each_neighbour(&cur_key[..n], |c| {
                if !tc_unchanged(c) || ctx.violates_bumpstop_guard(c) {
                    return;
                }
                let key = cand_key(c);
                if !seen.insert(key) {
                    return;
                }
                let (e, _) = self.eval_inner(ctx, c, true);
                hint_candidates += 1;
                if (e.failed_mask & !GATE_BALANCE) != 0 {
                    return;
                }
                let g = gain(e, c);
                if best.is_none_or(|(_, _, bg)| g.total_cmp(&bg) != std::cmp::Ordering::Less) {
                    best = Some((key, e, g));
                }
            });
            let step = step_idx + 1;
            on_progress(SearchProgress {
                stage: SearchStage::Hint,
                step,
                max_steps: MAX_STEPS,
                candidates: base_candidates + hint_candidates,
                fraction: 0.68 + 0.14 * (step as f64 / (step as f64 + 3.0)),
            });
            match best {
                Some((key, e, g)) if g > cur_gain + 1e-9 => {
                    cur_key = key;
                    cur_eval = e;
                    cur_gain = g;
                }
                _ => break,
            }
        }
        let extra_time = cur_eval.time_saved - from_eval.time_saved;
        (cur_eval.failed_mask == GATE_BALANCE && extra_time > HINT_MIN).then(|| {
            let final_cand = &cur_key[..n];
            let current = self.materialize(ctx, final_cand, true);
            PaceHint {
                changes: self.changes_with(ctx, from_cand, final_cand),
                extra_time,
                leaves_band: current
                    .cells
                    .iter()
                    .filter_map(|p| {
                        let t = p.target?;
                        (t.excess(p.predicted_ua) > 0.0).then(|| (p.cell, p.predicted_ua - t.centre))
                    })
                    .collect(),
            }
        })
    }

    fn changes_with(&self, ctx: &SolveCtx, from: &[i32], to: &[i32]) -> Vec<Change> {
        let mut alone = from.to_vec();
        let from_mv = self.space.mechanical(from);
        let from_preds: Vec<(Degrees, Gs)> = ctx
            .cells
            .iter()
            .map(|c| {
                let p = self.model.evaluate(&from_mv, c.state);
                (p.understeer, p.max_lat_g)
            })
            .collect();
        self.space
            .dims
            .iter()
            .enumerate()
            .filter(|(i, _)| from[*i] != to[*i])
            .map(|(i, d)| {
                alone[i] = to[i];
                let mv = self.space.mechanical(&alone);
                let strongest = ctx
                    .cells
                    .iter()
                    .zip(&from_preds)
                    .map(|(c, &(u0, g0))| {
                        let p1 = self.model.evaluate(&mv, c.state);
                        (c.cell, p1.understeer - u0, p1.max_lat_g - g0)
                    })
                    .max_by(|a, b| a.1.raw().abs().total_cmp(&b.1.raw().abs()));
                alone[i] = from[i];
                Change { kind: d.kind, from: from[i], to: to[i], strongest }
            })
            .collect()
    }

    pub fn solve(&self) -> Solution {
        self.solve_with_hint(true)
    }

    pub fn solve_with_hint(&self, compute_hint: bool) -> Solution {
        self.solve_with_progress(compute_hint, &mut |_| {})
    }

    pub fn solve_with_progress(&self, compute_hint: bool, on_progress: &mut dyn FnMut(SearchProgress)) -> Solution {
        let ctx = self.prepare();
        let n = ctx.base_idx.len();
        let base_key = cand_key(&ctx.base_idx);
        let (base_eval, _) = self.eval_inner(&ctx, &ctx.base_idx, false);
        let mut seen: HashSet<CandKey> = HashSet::from([base_key]);
        let mut cur_key = base_key;
        let mut cur_eval = base_eval;
        let mut candidates = 0usize;
        let mut any_passed = false;
        let mut rej_counts = [0usize; 4];

        on_progress(SearchProgress {
            stage: SearchStage::Balance,
            step: 0,
            max_steps: MAX_STEPS,
            candidates: 0,
            fraction: 0.15,
        });

        let max_dims = if ctx.asked_axes_mask.count_ones() >= 2 { MAX_MULTI_SLIDER_DIMS } else { MAX_PROPOSAL_DIMS };
        // Track the best strictly legal candidate separately so multi-step recovery
        // from a rule-induced Countersteer violation never commits an illegal state.
        let mut best_legal: Option<(CandKey, FastEval)> = (base_eval.failed_mask == 0).then_some((base_key, base_eval));
        for step_idx in 0..MAX_STEPS {
            let mut best: Option<(CandKey, FastEval)> = None;
            let mut best_recovery: Option<(CandKey, FastEval)> = None;
            let recovering_cs = best_legal.is_none() && cur_eval.failed_mask == GATE_COUNTERSTEER;
            self.space.for_each_neighbour(&cur_key[..n], |c| {
                let changed_dims = ctx.base_idx.iter().zip(c).filter(|(a, b)| a != b).count();
                if changed_dims > max_dims {
                    return;
                }
                if ctx.violates_bumpstop_guard(c) {
                    return;
                }
                if ctx.prefer_front_arb_soften
                    && ctx
                        .base_idx
                        .iter()
                        .zip(c)
                        .enumerate()
                        .any(|(i, (a, b))| (ctx.rear_roll_mask & (1 << i)) != 0 && b > a)
                {
                    return;
                }
                let key = cand_key(c);
                if !seen.insert(key) {
                    return;
                }
                let (e, _) = self.eval_inner(&ctx, c, true);
                candidates += 1;
                if e.failed_mask == 0 {
                    any_passed = true;
                    if best.is_none_or(|(_, b)| e.better_than(b)) {
                        best = Some((key, e));
                    }
                } else {
                    for (idx, (bit, _)) in GATES.iter().enumerate() {
                        if (e.failed_mask & bit) != 0 {
                            rej_counts[idx] += 1;
                        }
                    }
                    if recovering_cs
                        && e.failed_mask == GATE_COUNTERSTEER
                        && e.cs_deficit < cur_eval.cs_deficit - 1e-6
                        && best_recovery.is_none_or(|(_, b)| e.cs_deficit < b.cs_deficit - 1e-6)
                    {
                        best_recovery = Some((key, e));
                    }
                }
            });
            let step = step_idx + 1;
            on_progress(SearchProgress {
                stage: SearchStage::Balance,
                step,
                max_steps: MAX_STEPS,
                candidates,
                fraction: 0.15 + 0.50 * (step as f64 / (step as f64 + 4.0)),
            });
            match best {
                Some((key, e)) if best_legal.is_none_or(|(_, b)| e.better_than(b)) => {
                    cur_key = key;
                    cur_eval = e;
                    best_legal = Some((key, e));
                }
                _ => match best_recovery {
                    Some((key, e)) => {
                        cur_key = key;
                        cur_eval = e;
                    }
                    None => break,
                },
            }
        }

        if let Some((key, e)) = best_legal {
            cur_key = key;
            cur_eval = e;
        } else {
            cur_key = base_key;
            cur_eval = base_eval;
        }

        let mut rejected: BTreeMap<Gate, usize> = BTreeMap::new();
        for (idx, (_, gate)) in GATES.into_iter().enumerate() {
            if rej_counts[idx] > 0 {
                rejected.insert(gate, rej_counts[idx]);
            }
        }
        let chosen_cand = &cur_key[..n];
        let changed = chosen_cand != ctx.base_idx.as_slice();
        let outcome = if changed {
            Outcome::Changed
        } else if candidates > 0 && !any_passed {
            Outcome::AllRejected
        } else {
            Outcome::AlreadyBest
        };
        let hint = if compute_hint { self.pace_hint(&ctx, chosen_cand, cur_eval, candidates, on_progress) } else { None };
        let changes = self.changes_with(&ctx, &ctx.base_idx, chosen_cand);
        let base = self.materialize(&ctx, &ctx.base_idx, false);
        let chosen = if changed { self.materialize(&ctx, chosen_cand, true) } else { base.clone() };
        Solution { outcome, changes, candidates, rejected, hint, base, chosen }
    }
}
