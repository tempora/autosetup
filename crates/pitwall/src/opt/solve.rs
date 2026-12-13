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

use crate::chassis::{BalanceCell, CornerPhase};
use crate::metrics::balance::CellStats;
use crate::metrics::summary::StintSummary;
use crate::opt::space::{Candidate, DimKind, Space};
use crate::opt::target::{BalanceTarget, CellTarget, FeelAxis};
use crate::physics::{CornerState, MechanicalModel};
use crate::setup::CarSetup;
use crate::units::{Degrees, Gs, MetersPerSec};
use crate::validation::MIN_CELL_PASSES;

// Share of cornering time a click must save to be worth moving.
const CHANGE_COST: f64 = 0.0003;
// Extra sparsity cost per distinct setting touched so the solver picks the
// highest-leverage phase-matched levers instead of scattering clicks across
// every overlapping knob.
const DIM_COST: f64 = 0.003;
// Cornering-time equivalent of one tolerance of weighted band excess.
// Keeps balance dominant over pace outside the band while preserving a strict
// total order across candidates.
const EXCESS_WEIGHT: f64 = 0.25;
// Effective share of terminal-speed gain (v ∝ CdA^(-1/3)) realised across
// full-throttle straights (acceleration phase + terminal cruise).
const STRAIGHT_V_EFF: f64 = 0.55;
const MAX_STEPS: usize = 20;
pub const HINT_MIN: f64 = 0.003;
pub const COUNTERSTEER_S_PER_PASS: f64 = 0.05;
// Minimum extra rotation (deg) on a sliding cell before Gate::Countersteer
// blocks a candidate, so tiny cross-talk does not veto entry-focused moves.
const COUNTERSTEER_MARGIN_DEG: f64 = 0.015;

// Cost of moving from `from` to `to`: per click and per setting touched.
fn move_cost(from: &[i32], to: &[i32]) -> f64 {
    let clicks: i32 = from.iter().zip(to).map(|(a, b)| (a - b).abs()).sum();
    let dims = from.iter().zip(to).filter(|(a, b)| a != b).count() as f64;
    CHANGE_COST * f64::from(clicks) + DIM_COST * dims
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

impl<M: MechanicalModel> Solver<'_, M> {
    fn usable(&self) -> Vec<&CellStats> {
        self.cells.iter().filter(|c| c.passes >= MIN_CELL_PASSES).collect()
    }

    fn state(c: &CellStats) -> CornerState {
        CornerState::of_cell(c)
    }

    fn predict(&self, cand: &[i32]) -> Vec<CellPrediction> {
        let base_setup = self.space.setup.mechanical_vector();
        let cand_setup = self.space.mechanical(cand);
        let usable = self.usable();
        let total: f64 = usable.iter().map(|c| c.time_s.raw()).sum::<f64>().max(1e-9);
        usable
            .into_iter()
            .map(|c| {
                let p0 = self.model.evaluate(&base_setup, Self::state(c));
                let p1 = self.model.evaluate(&cand_setup, Self::state(c));
                CellPrediction {
                    cell: c.cell,
                    weight: c.time_s.raw() / total,
                    measured_ua: c.ua,
                    predicted_ua: c.ua + (p1.understeer - p0.understeer),
                    measured_lat: c.a_lat_p95,
                    predicted_lat: c.a_lat_p95 + (p1.max_lat_g - p0.max_lat_g),
                    v_min: c.v_min,
                    target: self.target.get(c.cell).copied(),
                    countersteer_s: c.countersteer_s.raw(),
                }
            })
            .collect()
    }

    // `base`: the unmoved candidate's cells, which no cell may end further outside its band than.
    fn evaluate(&self, cand: &[i32], base: Option<&[CellPrediction]>) -> Evaluated {
        let cells = self.predict(cand);
        let band_excess: f64 = cells.iter().filter_map(|p| Some(p.weight * p.target?.excess(p.predicted_ua))).sum();
        let base_idx = self.space.base();
        let clicks: i32 = cand.iter().zip(&base_idx).map(|(a, b)| (a - b).abs()).sum();
        let cornering: f64 = cells.iter().filter(|p| p.cell.phase != CornerPhase::Braking).map(|p| p.weight).sum();
        let base_mv = self.space.setup.mechanical_vector();
        let cand_mv = self.space.mechanical(cand);
        let drag_ratio = self.model.drag_ratio(&cand_mv, &base_mv);
        let v_max_frac = drag_ratio.powf(-1.0 / 3.0) - 1.0;
        let straight_weight = match (self.summary.straight_time_s, self.summary.flying_laps) {
            (Some(st), laps) if laps > 0 => {
                let corner_s: f64 = self.usable().iter().filter(|c| c.cell.phase != CornerPhase::Braking).map(|c| c.time_s.raw()).sum();
                let corner_per_lap = (corner_s / laps as f64).max(10.0);
                (st / corner_per_lap).clamp(0.15, 2.5)
            }
            _ => 0.5,
        };
        let straight_pace = straight_weight * STRAIGHT_V_EFF * v_max_frac;
        let v_max_delta_kmh = self.summary.v_max_ms.map(|v| v * 3.6 * v_max_frac);
        let time_saved = cells
            .iter()
            .filter(|p| p.cell.phase != CornerPhase::Braking && p.measured_lat.raw() > 0.0)
            .map(|p| p.weight / cornering.max(1e-9) * 0.5 * ((p.predicted_lat - p.measured_lat) / p.measured_lat))
            .sum::<f64>()
            + straight_pace;
        let pace = time_saved - move_cost(&base_idx, cand);

        let mut failed = Vec::new();
        // Weighted band excess over the cells `axis` covers (all cells for None).
        let excess = |cells: &[CellPrediction], axis: Option<FeelAxis>| -> f64 {
            cells
                .iter()
                .filter(|p| axis.is_none_or(|a| a.weight(p.cell) > 0.0))
                .filter_map(|p| Some(p.weight * p.target?.excess(p.predicted_ua)))
                .sum()
        };
        let asked = FeelAxis::ALL.into_iter().filter(|&a| self.target.sliders.get(a).raw().abs() > 1e-9).map(Some);
        if base.is_some_and(|b| std::iter::once(None).chain(asked).any(|axis| excess(&cells, axis) > excess(b, axis) + 1e-9)) {
            failed.push(Gate::Balance);
        }
        if self.repeats_undrivable(cand) {
            failed.push(Gate::Undrivable);
        }
        if self.flags.kerbs_unstable
            && self.space.dims.iter().zip(cand).any(|(d, &v)| d.kind.is_roll_stiffness() && v > d.base)
        {
            failed.push(Gate::KerbStiffening);
        }
        if self.toggles.countersteer_guard
            && cells.iter().any(|p| {
                // Only an explicit driver feel-slider nudge toward rotation overrides
                // the guard; a default fast-neutral target below measured_ua must not.
                let slider_shift: f64 = FeelAxis::ALL.iter().map(|&a| a.weight(p.cell) * self.target.sliders.get(a).raw()).sum();
                let asked_rotation = slider_shift < -1e-9;
                p.countersteer_s > COUNTERSTEER_S_PER_PASS
                    && !asked_rotation
                    && p.predicted_ua < p.measured_ua - Degrees::new(COUNTERSTEER_MARGIN_DEG)
            })
        {
            failed.push(Gate::Countersteer);
        }
        Evaluated { candidate: cand.to_vec(), cells, band_excess, pace, time_saved, v_max_delta_kmh, clicks, failed }
    }

    /* Further pace just outside the band: a walk from the proposal over
       candidates that fail no gate but Balance, ranked by time saved less
       CHANGE_COST per click from the proposal (no DIM_COST: a hint shows how
       much pace sits outside the band, not a sparse proposal).  */
    fn pace_hint(&self, from: &Evaluated, base: &Evaluated) -> Option<PaceHint> {
        let clicks = |e: &Evaluated| -> i32 { from.candidate.iter().zip(&e.candidate).map(|(a, b)| (a - b).abs()).sum() };
        let gain = |e: &Evaluated| e.time_saved - CHANGE_COST * f64::from(clicks(e));
        let tc_unchanged = |c: &[i32]| {
            self.space.dims.iter().enumerate().all(|(i, d)| {
                !matches!(d.kind, DimKind::TcMap | DimKind::TcCut | DimKind::TcSlip) || c[i] == from.candidate[i]
            })
        };
        let mut seen: HashSet<Candidate> = HashSet::from([from.candidate.clone()]);
        let mut current = from.clone();
        for _ in 0..MAX_STEPS {
            let best = self
                .space
                .neighbours(&current.candidate)
                .into_iter()
                .filter(|c| tc_unchanged(c) && seen.insert(c.clone()))
                .map(|c| self.evaluate(&c, Some(&base.cells)))
                .filter(|e| e.failed.iter().all(|g| *g == Gate::Balance))
                .max_by(|a, b| gain(a).total_cmp(&gain(b)));
            match best {
                Some(b) if gain(&b) > gain(&current) + 1e-9 => current = b,
                _ => break,
            }
        }
        let extra_time = current.time_saved - from.time_saved;
        (current.failed == [Gate::Balance] && extra_time > HINT_MIN).then(|| PaceHint {
            changes: self.changes(&from.candidate, &current.candidate),
            extra_time,
            leaves_band: current
                .cells
                .iter()
                .filter_map(|p| {
                    let t = p.target?;
                    (t.excess(p.predicted_ua) > 0.0).then(|| (p.cell, p.predicted_ua - t.centre))
                })
                .collect(),
        })
    }

    fn repeats_undrivable(&self, cand: &[i32]) -> bool {
        let Some(bad) = &self.flags.undrivable else { return false };
        self.space.dims.iter().zip(cand).any(|(d, &v)| {
            let keys = d.kind.keys();
            let Some(vals) = keys.iter().map(|k| bad.params.get(*k).map(|p| f64::from(p.value))).collect::<Option<Vec<_>>>()
            else {
                return false;
            };
            let bad_idx = (vals.iter().sum::<f64>() / vals.len() as f64).round() as i32;
            let step = bad_idx - d.base;
            step != 0 && (v - d.base) * step.signum() >= step.abs()
        })
    }

    #[inline]
    fn score(e: &Evaluated) -> f64 {
        e.pace - EXCESS_WEIGHT * e.band_excess
    }

    fn better(a: &Evaluated, b: &Evaluated) -> bool {
        Self::score(a) > Self::score(b) + 1e-9
    }

    fn changes(&self, from: &[i32], to: &[i32]) -> Vec<Change> {
        self.space
            .dims
            .iter()
            .enumerate()
            .filter(|(i, _)| from[*i] != to[*i])
            .map(|(i, d)| {
                let mut alone = from.to_vec();
                alone[i] = to[i];
                let strongest = self
                    .predict(&alone)
                    .into_iter()
                    .map(|p| (p.cell, p.predicted_ua - p.measured_ua, p.predicted_lat - p.measured_lat))
                    .max_by(|a, b| a.1.raw().abs().total_cmp(&b.1.raw().abs()));
                Change { kind: d.kind, from: from[i], to: to[i], strongest }
            })
            .collect()
    }

    pub fn solve(&self) -> Solution {
        let base_idx = self.space.base();
        let base = self.evaluate(&base_idx, None);
        let mut seen: HashSet<Candidate> = HashSet::from([base_idx.clone()]);
        let mut all: Vec<Evaluated> = Vec::new();
        let mut current = base.clone();
        for _ in 0..MAX_STEPS {
            let step: Vec<Evaluated> = self
                .space
                .neighbours(&current.candidate)
                .into_iter()
                .filter(|c| seen.insert(c.clone()))
                .map(|c| self.evaluate(&c, Some(&base.cells)))
                .collect();
            let best = step
                .iter()
                .filter(|e| e.failed.is_empty())
                .fold(None::<&Evaluated>, |acc, e| match acc {
                    Some(a) if !Self::better(e, a) => Some(a),
                    _ => Some(e),
                })
                .cloned();
            all.extend(step);
            match best {
                Some(b) if Self::better(&b, &current) => current = b,
                _ => break,
            }
        }

        let mut rejected: BTreeMap<Gate, usize> = BTreeMap::new();
        for g in all.iter().flat_map(|e| e.failed.iter()) {
            *rejected.entry(*g).or_default() += 1;
        }
        let outcome = if current.candidate != base_idx {
            Outcome::Changed
        } else if !all.is_empty() && all.iter().all(|e| !e.failed.is_empty()) {
            Outcome::AllRejected
        } else {
            Outcome::AlreadyBest
        };
        let hint = self.pace_hint(&current, &base);
        Solution {
            outcome,
            changes: self.changes(&base_idx, &current.candidate),
            candidates: all.len(),
            rejected,
            hint,
            base,
            chosen: current,
        }
    }
}
