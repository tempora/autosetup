/* Holdout validation harness for MechanicalModel implementations.
   Each HoldoutPair calibrates the baseline offset on stint A and evaluates
   predicted understeer and lateral-G deltas against stint B's measured
   telemetry from the same car and layout.  Each side carries its own
   measured a_lon, so driver pedal adaptation between stints is an input to
   the model rather than a setup effect it must explain.

   Real pairs come from StintMetrics: stints are grouped by (class, car
   model signature, layout), ordered chronologically, and consecutive stints
   on the same tyre compound whose mechanical setup changed are paired cell
   by cell where both have MIN_CELL_PASSES.
   Lateral G is the cell's p95 |a_lat|, scored in cornering phases only;
   speed is the cell's median apex speed.  */

use serde::{Deserialize, Serialize};

use crate::chassis::{CarClass, CornerPhase};
use crate::metrics::balance::CellStats;
use crate::metrics::stats::sign;
use crate::metrics::StintMetrics;
use crate::physics::{CornerState, MechanicalModel};
use crate::setup::MechanicalSetup;
use crate::telemetry::SessionMeta;
use crate::units::{Degrees, Gs, MetersPerSec};

pub const MIN_CELL_PASSES: usize = 5;
// Exits below this apex speed are traction limited rather than power limited.
pub const SLOW_EXIT_MAX: MetersPerSec = MetersPerSec::new(140.0 / 3.6);
const SETUP_CHANGE_EPS: f64 = 1e-9;
const DIRECTION_DEADBAND_DEG: f64 = 0.05;
// Degrees of understeer error per g of lateral error in the combined score.
pub const LAT_G_WEIGHT: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StintObservation {
    pub setup: MechanicalSetup,
    pub state: CornerState,
    pub measured_ua: Degrees,
    pub measured_lat_g: Gs,
}

impl StintObservation {
    pub fn from_cell(setup: MechanicalSetup, cell: &CellStats) -> Self {
        Self {
            setup,
            state: CornerState::of_cell(cell),
            measured_ua: cell.ua,
            measured_lat_g: cell.a_lat_p95,
        }
    }
}

// Reference model that predicts no change between any two setups.
pub struct NoChange;

impl MechanicalModel for NoChange {
    fn evaluate(&self, _: &MechanicalSetup, _: CornerState) -> crate::physics::CornerPrediction {
        crate::physics::CornerPrediction {
            max_lat_g: Gs::ZERO,
            traction_g: Gs::ZERO,
            understeer: Degrees::ZERO,
            lltd_front: 0.5,
            vertical_front: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HoldoutPair {
    pub baseline: StintObservation,
    pub holdout: StintObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HoldoutReport {
    pub pairs: usize,
    pub ua_mae_deg: f64,
    pub lat_g_mae: f64,
    pub ua_direction_accuracy: f64,
}

impl HoldoutReport {
    pub const EMPTY: Self = Self { pairs: 0, ua_mae_deg: 0.0, lat_g_mae: 0.0, ua_direction_accuracy: 0.0 };

    // Combined error, lower is better.
    #[inline]
    pub fn score(&self) -> f64 {
        self.ua_mae_deg + LAT_G_WEIGHT * self.lat_g_mae
    }

    // Pair-weighted combination of two reports over disjoint pair sets.
    pub fn merge(self, other: Self) -> Self {
        let n = self.pairs + other.pairs;
        if n == 0 {
            return Self::EMPTY;
        }
        let w = |a: f64, b: f64| (a * self.pairs as f64 + b * other.pairs as f64) / n as f64;
        Self {
            pairs: n,
            ua_mae_deg: w(self.ua_mae_deg, other.ua_mae_deg),
            lat_g_mae: w(self.lat_g_mae, other.lat_g_mae),
            ua_direction_accuracy: w(self.ua_direction_accuracy, other.ua_direction_accuracy),
        }
    }
}

pub fn evaluate_holdout<'a, M: MechanicalModel>(
    model: &M,
    pairs: impl IntoIterator<Item = &'a HoldoutPair>,
) -> HoldoutReport {
    let (n, ua_err_sum, lat_n, lat_err_sum, dir_hits) = pairs.into_iter().fold(
        (0usize, 0.0_f64, 0usize, 0.0_f64, 0usize),
        |(n, ua_acc, lat_n, lat_acc, hits), pair| {
            let pred_a = model.evaluate(&pair.baseline.setup, pair.baseline.state);
            let pred_b = model.evaluate(&pair.holdout.setup, pair.holdout.state);

            let pred_dua = (pred_b.understeer - pred_a.understeer).raw();
            let meas_dua = (pair.holdout.measured_ua - pair.baseline.measured_ua).raw();

            // Braking cells sit before turn-in: their a_lat is not limit grip.
            let lat_err = (pair.baseline.state.phase != CornerPhase::Braking).then(|| {
                let pred_dlat = (pred_b.max_lat_g - pred_a.max_lat_g).raw();
                let meas_dlat = (pair.holdout.measured_lat_g - pair.baseline.measured_lat_g).raw();
                (pred_dlat - meas_dlat).abs()
            });

            let dir_ok = if meas_dua.abs() < DIRECTION_DEADBAND_DEG {
                pred_dua.abs() < DIRECTION_DEADBAND_DEG
            } else {
                sign(pred_dua) == sign(meas_dua)
            };

            (
                n + 1,
                ua_acc + (pred_dua - meas_dua).abs(),
                lat_n + usize::from(lat_err.is_some()),
                lat_acc + lat_err.unwrap_or(0.0),
                hits + usize::from(dir_ok),
            )
        },
    );

    if n == 0 {
        return HoldoutReport::EMPTY;
    }
    let nf = n as f64;
    HoldoutReport {
        pairs: n,
        ua_mae_deg: ua_err_sum / nf,
        lat_g_mae: if lat_n > 0 { lat_err_sum / lat_n as f64 } else { 0.0 },
        ua_direction_accuracy: dir_hits as f64 / nf,
    }
}

/* A predicted against a measured change on holdout pairs, next to NoChange's
   error (|measured change|).  Two are scored:
     corner speed  apex cells: predicted Δv/v = √((a + Δa_pred)/a) − 1 on the
                   same line, against measured Δv_min/v_min; v_min and p95
                   a_lat come apart on real stints, so this checks grip
                   predictions against what the car actually carried
     traction      slow-corner exits (traction rather than power limited):
                   predicted Δtraction_g against measured Δa_lon  */
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct DeltaReport {
    pub pairs: usize,
    pub mae: f64,
    pub no_change_mae: f64,
    pub direction_accuracy: f64,
}

impl DeltaReport {
    fn from_errors(errs: &[(f64, f64)]) -> Self {
        if errs.is_empty() {
            return Self::default();
        }
        let n = errs.len() as f64;
        Self {
            pairs: errs.len(),
            mae: errs.iter().map(|(p, m)| (p - m).abs()).sum::<f64>() / n,
            no_change_mae: errs.iter().map(|(_, m)| m.abs()).sum::<f64>() / n,
            direction_accuracy: errs.iter().filter(|(p, m)| sign(*p) == sign(*m)).count() as f64 / n,
        }
    }

    // The model beats NoChange by `margin` on at least `min_pairs` pairs.
    pub fn beats_no_change(&self, margin: f64, min_pairs: usize) -> bool {
        self.pairs >= min_pairs && self.mae < self.no_change_mae - margin
    }
}

pub fn evaluate_corner_speed<'a, M: MechanicalModel>(
    model: &M,
    pairs: impl IntoIterator<Item = &'a HoldoutPair>,
) -> DeltaReport {
    let errs: Vec<(f64, f64)> = pairs
        .into_iter()
        .filter(|p| p.baseline.state.phase == CornerPhase::Mid && p.baseline.measured_lat_g.raw() > 0.0)
        .map(|p| {
            let a = model.evaluate(&p.baseline.setup, p.baseline.state).max_lat_g;
            let b = model.evaluate(&p.holdout.setup, p.holdout.state).max_lat_g;
            let lat = p.baseline.measured_lat_g.raw();
            let pred = ((lat + (b - a).raw()) / lat).max(0.0).sqrt() - 1.0;
            let meas = p.holdout.state.speed / p.baseline.state.speed - 1.0;
            (pred, meas)
        })
        .collect();
    DeltaReport::from_errors(&errs)
}

pub fn evaluate_traction<'a, M: MechanicalModel>(
    model: &M,
    pairs: impl IntoIterator<Item = &'a HoldoutPair>,
) -> DeltaReport {
    let errs: Vec<(f64, f64)> = pairs
        .into_iter()
        .filter(|p| p.baseline.state.phase == CornerPhase::Exit && p.baseline.state.speed < SLOW_EXIT_MAX)
        .map(|p| {
            let a = model.evaluate(&p.baseline.setup, p.baseline.state).traction_g;
            let b = model.evaluate(&p.holdout.setup, p.holdout.state).traction_g;
            ((b - a).raw(), (p.holdout.state.a_lon - p.baseline.state.a_lon).raw())
        })
        .collect();
    DeltaReport::from_errors(&errs)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StintKey {
    pub class: CarClass,
    // CarSetup::signature: the car model across liveries.
    pub signature: String,
    pub layout: String,
}

#[derive(Debug, Clone)]
pub struct Stint {
    pub key: StintKey,
    pub car_name: String,
    // Chronological sort key (LMU file names embed the UTC start time).
    pub label: String,
    pub setup: MechanicalSetup,
    // Per-wheel tyre compound clicks; stints on different compounds never pair.
    pub compound: Vec<i32>,
    pub cells: Vec<CellStats>,
}

impl Stint {
    pub fn new(label: impl Into<String>, meta: &SessionMeta, metrics: &StintMetrics) -> Self {
        Self {
            key: StintKey { class: metrics.class, signature: meta.setup.signature(), layout: meta.layout.clone() },
            car_name: meta.car_name.clone(),
            label: label.into(),
            setup: meta.setup.mechanical_vector(),
            compound: meta.setup.params.iter().filter(|(k, _)| k.starts_with("WM_COMPOUND")).map(|(_, p)| p.value).collect(),
            cells: metrics.cells_off_kerb(),
        }
    }
}

// A pair tagged with its (car, layout) group for grouped cross-validation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GroupedPair {
    pub group: usize,
    pub pair: HoldoutPair,
}

// Cell-by-cell pairs between two stints of the same car and layout.
pub fn pair_stints(a: &Stint, b: &Stint) -> Vec<HoldoutPair> {
    a.cells
        .iter()
        .filter(|c| c.passes >= MIN_CELL_PASSES)
        .filter_map(|ca| {
            let cb = b.cells.iter().find(|cb| cb.cell == ca.cell && cb.passes >= MIN_CELL_PASSES)?;
            Some(HoldoutPair {
                baseline: StintObservation::from_cell(a.setup, ca),
                holdout: StintObservation::from_cell(b.setup, cb),
            })
        })
        .collect()
}

// Groups stints by key and pairs chronologically consecutive stints on the
// same compound whose mechanical setup changed.  Groups are numbered in key order.
pub fn holdout_pairs(stints: &[Stint]) -> Vec<(StintKey, Vec<GroupedPair>)> {
    let mut keys: Vec<&StintKey> = stints.iter().map(|s| &s.key).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .enumerate()
        .map(|(group, key)| {
            let mut members: Vec<&Stint> = stints.iter().filter(|s| &s.key == key).collect();
            members.sort_by(|a, b| a.label.cmp(&b.label));
            let pairs = members
                .windows(2)
                .filter(|w| w[0].compound == w[1].compound && w[0].setup.max_abs_diff(&w[1].setup) > SETUP_CHANGE_EPS)
                .flat_map(|w| pair_stints(w[0], w[1]))
                .map(|pair| GroupedPair { group, pair })
                .collect();
            (key.clone(), pairs)
        })
        .collect()
}

#[cfg(all(test, feature = "duckdb-native"))]
mod tests {
    use std::collections::BTreeMap;

    use super::{holdout_pairs, GroupedPair, Stint};
    use crate::chassis::CarClass;
    use crate::metrics::analyse_stint;
    use crate::physics::calibrate::{calibrate_car, calibrate_class, DEFAULT_FOLDS};
    use crate::physics::calibration::{CalibrationSet, CALIBRATION_FILE};
    use crate::telemetry::duckdb::DuckDbRecording;
    use crate::telemetry::TelemetrySource;
    use crate::testdata::{local_liveries, local_recordings};

    const MIN_CLASS_PAIRS: usize = 10;

    /* Groups real stints by (car, layout), pairs consecutive stints whose
       setup changed, then per class: calibrates VehicleParams, prunes terms
       that do not improve held-out accuracy, and requires the cross-validated
       calibrated model to beat the uncalibrated class baseline.  With
       PITWALL_WRITE_CALIBRATION set it writes calibration.json, which the
       planner loads.
       Run: cargo test -p pitwall --release -- --ignored --nocapture
       (with PITWALL_CAR_LIST for per-vehicle wheelbases).  */
    #[test]
    #[ignore = "requires PITWALL_TELEMETRY_DIR with LMU .duckdb recordings"]
    fn real_holdout_pairs_calibrate_and_prune_terms() {
        let liveries = local_liveries();
        println!("{} liveries with a known vehicle", liveries.len());
        let stints: Vec<Stint> = local_recordings()
            .into_iter()
            .filter_map(|path| {
                let name = path.file_name()?.to_string_lossy().to_string();
                let rec = DuckDbRecording::open(&path).map_err(|e| println!("{name}: skipped (open: {e})")).ok()?;
                let meta = rec.metadata().ok()?;
                if meta.setup.params.is_empty() {
                    println!("{name}: skipped (no CarSetup; LMU not in English?)");
                    return None;
                }
                let m = analyse_stint(&rec, liveries.get(&meta.livery).map(|v| v.folder.as_str())).map_err(|e| println!("{name}: skipped ({e})")).ok()?;
                Some(Stint::new(name, &meta, &m))
            })
            .collect();

        let mut by_class: BTreeMap<CarClass, Vec<GroupedPair>> = BTreeMap::new();
        let mut by_car: BTreeMap<(CarClass, String), Vec<GroupedPair>> = BTreeMap::new();
        for (key, pairs) in holdout_pairs(&stints) {
            let names: std::collections::BTreeSet<&str> =
                stints.iter().filter(|s| s.key == key).map(|s| s.car_name.as_str()).collect();
            println!("{:?} {} @ {}: {} pairs ({})", key.class, key.signature, key.layout, pairs.len(), names.into_iter().collect::<Vec<_>>().join(", "));
            by_class.entry(key.class).or_default().extend(pairs.iter().copied());
            by_car.entry((key.class, key.signature.clone())).or_default().extend(pairs);
        }

        let mut calibrated = 0;
        let mut set = CalibrationSet::default();
        for (class, pairs) in by_class.iter().filter(|(_, p)| p.len() >= MIN_CLASS_PAIRS) {
            let cal = calibrate_class(*class, pairs, DEFAULT_FOLDS);
            println!("\n{class:?}: {} pairs", pairs.len());
            println!("  no change  {:?} score {:.4}", cal.no_change, cal.no_change.score());
            println!("  baseline   {:?} score {:.4}", cal.baseline, cal.baseline.score());
            println!("  calibrated {:?} score {:.4}", cal.calibrated, cal.calibrated.score());
            for a in &cal.ablations {
                println!("  {:?}: gain {:+.4} -> {}", a.term, a.gain(), if a.improves() { "kept" } else { "pruned" });
            }
            println!("  corner spd {:?}", cal.corner_speed);
            println!("  traction   {:?}", cal.traction);
            println!("  lambda {} pinned {:?} {:?}", cal.lambda, cal.pinned, cal.verification());
            println!("  params {:?}", cal.params);

            assert_eq!(cal.calibrated.pairs, pairs.len());
            assert!(cal.calibrated.score().is_finite());
            assert!(
                cal.calibrated.score() <= cal.baseline.score(),
                "{class:?}: calibration made held-out accuracy worse ({:.4} > {:.4})",
                cal.calibrated.score(),
                cal.baseline.score()
            );
            calibrated += 1;
            set.classes.insert(*class, cal);
        }
        for ((class, sig), pairs) in by_car.iter().filter(|(_, p)| p.len() >= MIN_CLASS_PAIRS) {
            let mine: std::collections::BTreeSet<usize> = pairs.iter().map(|p| p.group).collect();
            let others: Vec<GroupedPair> = by_class.get(class).into_iter().flatten().filter(|p| !mine.contains(&p.group)).copied().collect();
            let (cal, class_on_car) = calibrate_car(*class, &others, pairs, DEFAULT_FOLDS);
            let names: std::collections::BTreeSet<&str> =
                stints.iter().filter(|s| s.key.signature == *sig).map(|s| s.car_name.as_str()).collect();
            println!("\nCAR {class:?} {sig} ({}): {} pairs, {} of other cars", names.into_iter().collect::<Vec<_>>().join(", "), pairs.len(), others.len());
            println!("  class without it {class_on_car:?} score {:.4}", class_on_car.score());
            let Some(cal) = cal else {
                println!("  not kept: {}", if others.is_empty() { "the only car of its class" } else { "does not beat the class" });
                continue;
            };
            println!("  no change  {:?} score {:.4}", cal.no_change, cal.no_change.score());
            println!("  calibrated {:?} score {:.4}", cal.calibrated, cal.calibrated.score());
            println!("  lambda {} pinned {:?} {:?}", cal.lambda, cal.pinned, cal.verification());
            set.cars.insert(sig.clone(), cal);
        }
        assert!(calibrated > 0, "no class with {MIN_CLASS_PAIRS}+ holdout pairs");
        if let Some(target) = std::env::var_os("PITWALL_WRITE_CALIBRATION") {
            let path = if target == "1" || target.is_empty() {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(CALIBRATION_FILE)
            } else {
                std::path::PathBuf::from(target)
            };
            std::fs::write(&path, set.to_json()).unwrap();
            println!("\nwrote {}", path.display());
        }
    }
}
