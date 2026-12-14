/* Per-class VehicleParams calibration against real holdout pairs.
   `fit` runs bounded coordinate descent over KNOBS, minimising
   HoldoutReport::score plus a ridge penalty λ·Σ((p − p0)/range)² that holds
   each knob at its class baseline unless the pairs pay for moving it.  λ is
   chosen from LAMBDAS by cross-validated score.

   Accuracy is only ever reported out of sample: `cross_validate` fits on all
   but one fold and scores the held-out fold, with folds formed by (car,
   layout) group when at least two groups exist (leave-one-group-out), else by
   pair index.  `ablate` compares cross-validated accuracy with and without
   each physics term; `calibrate_class` drops every term that does not
   improve held-out accuracy by more than MIN_TERM_GAIN before the final fit.
   Balance, grip and traction are verified separately against NoChange
   (predicting no difference between setups) on the same pairs: balance by
   cross-validated understeer error (UA_MARGIN_DEG); grip by predicted apex
   speed change against measured v_min (SPEED_MARGIN), the quantity the
   planner's objective rests on; traction by slow-exit a_lon.

   A car's own calibration starts from its class fitted without the car's
   pairs, so its cross-validated accuracy never rests on pairs the start
   already saw, and it is kept only when it beats that class model on the
   car's pairs (all held out from it) by more than MIN_TERM_GAIN.  */

use serde::{Deserialize, Serialize};

use crate::chassis::CarClass;
use crate::physics::{QssModel, Term, Terms, VehicleParams};
use crate::validation::{
    evaluate_corner_speed, evaluate_holdout, evaluate_traction, DeltaReport, GroupedPair, HoldoutPair, HoldoutReport, NoChange,
};

const STEPS: [f64; 3] = [0.25, 0.08, 0.025];
const MAX_SWEEPS: usize = 25;
const MIN_IMPROVEMENT: f64 = 1e-9;
pub const MIN_TERM_GAIN: f64 = 1e-3;
pub const DEFAULT_FOLDS: usize = 5;
pub const LAMBDAS: [f64; 5] = [0.03, 0.1, 0.3, 1.0, 3.0];
pub const UA_MARGIN_DEG: f64 = 0.005;
pub const TRACTION_MARGIN_G: f64 = 0.002;
// Share of apex speed the model must beat NoChange by.
pub const SPEED_MARGIN: f64 = 0.002;
pub const MIN_DELTA_PAIRS: usize = 5;

#[derive(Clone, Copy)]
pub struct Knob {
    pub name: &'static str,
    get: fn(&VehicleParams) -> f64,
    set: fn(&mut VehicleParams, f64),
    lo: f64,
    hi: f64,
}

macro_rules! knobs {
    ($($field:ident in ($lo:expr, $hi:expr)),+ $(,)?) => {
        pub const KNOBS: &[Knob] = &[$(Knob {
            name: stringify!($field),
            get: |p| p.$field,
            set: |p, v| p.$field = v,
            lo: $lo,
            hi: $hi,
        }),+];
    };
}

knobs! {
    understeer_gain_deg in (0.5, 14.0),
    diff_gain_deg in (0.0, 1.5),
    diff_ramp_lock in (0.0, 1.0),
    engine_brake_g in (0.0, 0.25),
    mu_nominal in (1.2, 2.2),
    load_sensitivity in (0.06, 0.30),
    cg_height_m in (0.20, 0.60),
    aero_cl_a in (0.3, 3.5),
    aero_front_base in (0.35, 0.55),
    aero_rake_gain in (0.0, 0.30),
    aero_wing_balance_gain in (-0.35, 0.0),
    rake_mech_lltd_gain in (0.0, 0.18),
    tc_map_gain_deg in (0.0, 1.5),
    tc_cut_gain_deg in (0.0, 1.5),
    tc_slip_gain_deg in (0.0, 1.5),
}

// Effective bounds for a knob, keeping aero_cl_a within ±50% of the class baseline
// so coordinate descent cannot turn a prototype into a low-downforce car on noise.
fn knob_bounds(knob: &Knob, start: &VehicleParams) -> (f64, f64) {
    if knob.name == "aero_cl_a" {
        let base = (knob.get)(start);
        ((0.5 * base).max(knob.lo), (1.5 * base).min(knob.hi))
    } else {
        (knob.lo, knob.hi)
    }
}

fn penalty(params: &VehicleParams, start: &VehicleParams, lambda: f64) -> f64 {
    lambda
        * KNOBS
            .iter()
            .map(|k| {
                let (lo, hi) = knob_bounds(k, start);
                (((k.get)(params) - (k.get)(start)) / (hi - lo)).powi(2)
            })
            .sum::<f64>()
}

fn objective(params: VehicleParams, start: &VehicleParams, terms: Terms, pairs: &[HoldoutPair], lambda: f64) -> f64 {
    evaluate_holdout(&QssModel::with_terms(params, terms), pairs).score() + penalty(&params, start, lambda)
}

pub fn fit(start: VehicleParams, terms: Terms, pairs: &[HoldoutPair], lambda: f64) -> VehicleParams {
    if pairs.is_empty() {
        return start;
    }
    let mut best = start;
    let mut best_score = objective(best, &start, terms, pairs, lambda);
    for frac in STEPS {
        for _ in 0..MAX_SWEEPS {
            let mut improved = false;
            for knob in KNOBS {
                let (lo, hi) = knob_bounds(knob, &start);
                let step = frac * (hi - lo);
                for dir in [1.0, -1.0] {
                    let mut cand = best;
                    (knob.set)(&mut cand, ((knob.get)(&best) + dir * step).clamp(lo, hi));
                    let s = objective(cand, &start, terms, pairs, lambda);
                    if s < best_score - MIN_IMPROVEMENT {
                        best = cand;
                        best_score = s;
                        improved = true;
                        break;
                    }
                }
            }
            if !improved {
                break;
            }
        }
    }
    best
}

// Knobs the fit left at a bound of their range.
pub fn pinned(params: &VehicleParams, start: &VehicleParams) -> Vec<&'static str> {
    KNOBS
        .iter()
        .filter(|k| {
            let (lo, hi) = knob_bounds(k, start);
            let v = (k.get)(params);
            (v - lo).abs() < 1e-9 || (v - hi).abs() < 1e-9
        })
        .map(|k| k.name)
        .collect()
}

// Fold label per pair: its group when two or more groups exist, else index mod folds.
fn fold_labels(pairs: &[GroupedPair], folds: usize) -> Vec<usize> {
    let mut groups: Vec<usize> = pairs.iter().map(|p| p.group).collect();
    groups.sort_unstable();
    groups.dedup();
    if groups.len() >= 2 {
        pairs.iter().map(|p| p.group).collect()
    } else {
        (0..pairs.len()).map(|i| i % folds.max(2)).collect()
    }
}

pub fn cross_validate(start: VehicleParams, terms: Terms, pairs: &[GroupedPair], folds: usize, lambda: f64) -> HoldoutReport {
    let labels = fold_labels(pairs, folds);
    let mut distinct = labels.clone();
    distinct.sort_unstable();
    distinct.dedup();
    distinct
        .into_iter()
        .map(|fold| {
            let (test, train): (Vec<HoldoutPair>, Vec<HoldoutPair>) = pairs
                .iter()
                .zip(&labels)
                .fold((Vec::new(), Vec::new()), |(mut te, mut tr), (p, &l)| {
                    if l == fold { te.push(p.pair) } else { tr.push(p.pair) }
                    (te, tr)
                });
            let params = fit(start, terms, &train, lambda);
            evaluate_holdout(&QssModel::with_terms(params, terms), &test)
        })
        .fold(HoldoutReport::EMPTY, HoldoutReport::merge)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ablation {
    pub term: Term,
    pub with: HoldoutReport,
    pub without: HoldoutReport,
}

impl Ablation {
    // Held-out score gained by keeping the term (positive = term helps).
    #[inline]
    pub fn gain(&self) -> f64 {
        self.without.score() - self.with.score()
    }

    #[inline]
    pub fn improves(&self) -> bool {
        self.gain() > MIN_TERM_GAIN
    }
}

pub fn ablate(start: VehicleParams, terms: Terms, pairs: &[GroupedPair], folds: usize, lambda: f64) -> Vec<Ablation> {
    let with = cross_validate(start, terms, pairs, folds, lambda);
    Term::OPTIONAL
        .iter()
        .filter(|&&t| terms.enabled(t))
        .map(|&term| Ablation {
            term,
            with,
            without: cross_validate(start, terms.with(term, false), pairs, folds, lambda),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassCalibration {
    pub class: CarClass,
    pub params: VehicleParams,
    // Terms that improved held-out accuracy.
    pub terms: Terms,
    pub lambda: f64,
    // Predicting no change, scored on every pair.
    pub no_change: HoldoutReport,
    // Uncalibrated class baseline, all terms, scored on every pair.
    pub baseline: HoldoutReport,
    // Cross-validated accuracy of the pruned, fitted model.
    pub calibrated: HoldoutReport,
    pub ablations: Vec<Ablation>,
    // Apex speed and exit traction of the final model on every pair (the fit sees neither).
    #[serde(default)]
    pub corner_speed: DeltaReport,
    #[serde(default)]
    pub traction: DeltaReport,
    // Knobs left at a bound by the final fit.
    pub pinned: Vec<String>,
    // Per-car entries: the class model fitted without this car, scored on its pairs.
    #[serde(default)]
    pub class_on_car: Option<HoldoutReport>,
}

impl ClassCalibration {
    #[inline]
    pub fn verification(&self) -> Verification {
        Verification {
            balance: self.calibrated.ua_mae_deg < self.no_change.ua_mae_deg - UA_MARGIN_DEG,
            grip: self.corner_speed.beats_no_change(SPEED_MARGIN, MIN_DELTA_PAIRS),
            traction: self.traction.beats_no_change(TRACTION_MARGIN_G, MIN_DELTA_PAIRS),
            pairs: self.calibrated.pairs,
        }
    }
}

// Whether a class's model predicts setup changes better than "no change".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verification {
    pub balance: bool,
    pub grip: bool,
    // Exit traction predictions beat "no change" on slow-corner exits.
    #[serde(default)]
    pub traction: bool,
    pub pairs: usize,
}

pub fn calibrate_class(class: CarClass, pairs: &[GroupedPair], folds: usize) -> ClassCalibration {
    calibrate_from(class, VehicleParams::for_class(class), pairs, folds)
}

// Calibrates starting from (and regularising toward) `start`: used directly
// with class baselines, or with a class's fitted params for per-car calibration.
pub fn calibrate_from(class: CarClass, start: VehicleParams, pairs: &[GroupedPair], folds: usize) -> ClassCalibration {
    let all: Vec<HoldoutPair> = pairs.iter().map(|p| p.pair).collect();
    let pick_lambda = |terms: Terms| {
        LAMBDAS
            .iter()
            .map(|&l| (l, cross_validate(start, terms, pairs, folds, l).score()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(LAMBDAS[0], |(l, _)| l)
    };
    let init_lambda = pick_lambda(Terms::ALL);
    let ablations = ablate(start, Terms::ALL, pairs, folds, init_lambda);
    let terms = ablations.iter().fold(Terms::ALL, |t, a| t.with(a.term, a.improves()));
    let lambda = pick_lambda(terms);
    let params = fit(start, terms, &all, lambda);
    ClassCalibration {
        class,
        terms,
        lambda,
        no_change: evaluate_holdout(&NoChange, &all),
        baseline: evaluate_holdout(&QssModel::new(start), &all),
        calibrated: cross_validate(start, terms, pairs, folds, lambda),
        ablations,
        pinned: pinned(&params, &start).into_iter().map(String::from).collect(),
        corner_speed: evaluate_corner_speed(&QssModel::with_terms(params, terms), &all),
        traction: evaluate_traction(&QssModel::with_terms(params, terms), &all),
        params,
        class_on_car: None,
    }
}

/* A car's calibration from its own pairs, started from the class fitted on
   `others` (the class's pairs of every other car); None when it does not beat
   that class model on the car's pairs, or when no other car exists (the class
   calibration is then the car's own).  */
pub fn calibrate_car(class: CarClass, others: &[GroupedPair], car: &[GroupedPair], folds: usize) -> (Option<ClassCalibration>, HoldoutReport) {
    let (start, terms) = if others.is_empty() {
        (VehicleParams::for_class(class), Terms::ALL)
    } else {
        let c = calibrate_class(class, others, folds);
        (c.params, c.terms)
    };
    let car_all: Vec<HoldoutPair> = car.iter().map(|p| p.pair).collect();
    let class_on_car = evaluate_holdout(&QssModel::with_terms(start, terms), &car_all);
    let own = ClassCalibration { class_on_car: Some(class_on_car), ..calibrate_from(class, start, car, folds) };
    let keep = !others.is_empty() && own.calibrated.score() < class_on_car.score() - MIN_TERM_GAIN;
    (keep.then_some(own), class_on_car)
}
