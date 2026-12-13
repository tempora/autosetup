/* Balance per corner pass and its per-stint aggregation by BalanceCell.
   The kinematic reference is the yaw rate a neutral car would have at this
   speed and road-wheel angle, r_ref = v·δ/L.  The understeer angle is

       ua = s · (δ − L·r/v)        (road-wheel deg, + understeer)

   where s is the sign of the yaw rate (the way the car is turning), falling
   back to the steering sign when barely turning.  Signing by yaw keeps a
   countersteer correction reading as oversteer.

   Overdrive: lock added past the front tyres' peak raises ua without raising
   lateral g, so it measures the driving more than the car.  At the apex
   (Mid), where lateral g plateaus, each sample's balance is the least ua
   (smoothed over OVERDRIVE_SMOOTH) at which the apex had already reached at
   least its lateral g; the ua above that is overdrive.  Entry and exit keep
   the raw ua: there g builds or falls, and the envelope would only track
   noise dips.  On 91 identical-setup stint pairs this cut apex
   stint-to-stint spread from 0.29 to 0.22 deg (slow) and 0.19 to 0.06 deg
   (fast).

   Each pass yields one PhaseObs per phase with at least MIN_PHASE_WEIGHT
   samples of weight, carrying the variance of its median.  Cells pool passes
   with a DerSimonian–Laird random-effects mean (τ² ≥ TAU2_MIN), so one long
   pass cannot outweigh many short ones.  */

use serde::{Deserialize, Serialize};

use crate::chassis::{BalanceCell, CornerPhase};
use crate::metrics::corners::Pass;
use crate::metrics::signals::{Signals, SteeringGeometry, DT, GRID_HZ};
use crate::metrics::stats::{mean, median, sign, weighted_mean, weighted_quantile};
use crate::units::{Degrees, Gs, MetersPerSec, Seconds};

const MIN_PHASE_WEIGHT: f64 = GRID_HZ / 5.0;
const MIN_REF_YAW: f64 = 0.05;
const NOISE_FLOOR: f64 = 0.02 * 0.02;
const CORR_S: f64 = 0.2;
const TAU2_MIN: f64 = 0.1 * 0.1;
const COUNTER_MIN_SW_DEG: f64 = 5.0;
const COUNTER_MIN_YAW: f64 = 0.1;
// Front-saturation plateau: turning above 0.7 g while adding > 2 deg/s of road-wheel
// lock with lateral acceleration flat or falling (<= 0.15 g/s).
const PUSH_MIN_LAT_G: f64 = 0.7;
const PUSH_MIN_DSTEER_DEG_S: f64 = 2.0;
const PUSH_MAX_DLAT_G_S: f64 = 0.15;
// Rear yaw overshoot: turning above 0.6 g with yaw rate outrunning steering (ua < -0.3 deg).
const OVERSHOOT_MIN_LAT_G: f64 = 0.6;
const OVERSHOOT_MAX_UA_DEG: f64 = -0.3;
// Weighted share of a phase spent on SurfaceTypes == 5 before the whole pass is
// flagged as on-kerb; brief apex grazes do not bias the phase median.
const KERB_PASS_SHARE: f64 = 0.08;
// Samples (0.5 s) ua is smoothed over before the overdrive envelope.
const OVERDRIVE_SMOOTH: usize = 25;

#[derive(Debug, Clone)]
pub struct SampleBalance {
    // Understeer angle, deg.
    pub ua: Vec<f64>,
    // The same smoothed over OVERDRIVE_SMOOTH.
    pub ua_smooth: Vec<f64>,
    // Neutral-car yaw rate, rad/s.
    pub r_ref: Vec<f64>,
    pub countersteer: Vec<bool>,
    // Front tyre saturation: steering increasing into the turn while |a_lat| plateaus.
    pub front_push: Vec<bool>,
    // Rear slip exceeding front slip (ua < OVERSHOOT_MAX_UA_DEG while cornering).
    pub yaw_overshoot: Vec<bool>,
}

impl SampleBalance {
    pub fn compute(sig: &Signals, geom: &SteeringGeometry) -> Self {
        let l = geom.wheelbase.raw();
        let n = sig.len();
        let mut ua = Vec::with_capacity(n);
        let mut r_ref = Vec::with_capacity(n);
        let mut countersteer = Vec::with_capacity(n);
        let mut delta_deg = Vec::with_capacity(n);
        let mut turn_sign = Vec::with_capacity(n);
        for i in 0..n {
            let delta = geom.road_wheel_rad(sig.steer[i]);
            let r = sig.yaw_rate[i];
            let v = sig.speed[i].max(1.0);
            let s = if r.abs() > MIN_REF_YAW / 2.0 { sign(r) } else { sign(delta) };
            let sw_deg = sig.steer[i] * geom.half_lock.raw();
            let counter = sign(sig.steer[i]) != sign(r)
                && sw_deg.abs() > COUNTER_MIN_SW_DEG
                && r.abs() > COUNTER_MIN_YAW;
            ua.push((s * (delta - l * r / v)).to_degrees());
            r_ref.push(v * delta / l);
            countersteer.push(counter);
            delta_deg.push(delta.to_degrees());
            turn_sign.push(s);
        }
        // Central-difference over ~0.1 s (5 samples at 50 Hz) to suppress sample jitter.
        let step = 5usize;
        let span_s = step as f64 * DT;
        let mut front_push = vec![false; n];
        let mut yaw_overshoot = vec![false; n];
        for i in 0..n {
            let alat = sig.a_lat[i].abs();
            yaw_overshoot[i] = alat > OVERSHOOT_MIN_LAT_G && ua[i] < OVERSHOOT_MAX_UA_DEG;
            if i >= step && !countersteer[i] && alat > PUSH_MIN_LAT_G && ua[i] > 0.2 {
                let d_steer = turn_sign[i] * (delta_deg[i] - delta_deg[i - step]) / span_s;
                let d_lat = (alat - sig.a_lat[i - step].abs()) / span_s;
                front_push[i] = d_steer > PUSH_MIN_DSTEER_DEG_S && d_lat <= PUSH_MAX_DLAT_G_S;
            }
        }
        let ua_smooth = crate::metrics::stats::moving_average(&ua, OVERDRIVE_SMOOTH);
        Self { ua, ua_smooth, r_ref, countersteer, front_push, yaw_overshoot }
    }

    // r_ref − r (rad/s) per sample.
    pub fn yaw_error(&self, sig: &Signals) -> Vec<f64> {
        self.r_ref.iter().zip(&sig.yaw_rate).map(|(a, b)| a - b).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PhaseObs {
    pub lap: usize,
    pub corner: usize,
    pub cell: BalanceCell,
    // Phase weight in samples at GRID_HZ.
    pub weight: f64,
    pub v_min: MetersPerSec,
    pub v_mean: MetersPerSec,
    pub a_lat_mean: Gs,
    pub a_lat_p95: Gs,
    pub a_lon: Gs,
    // Overdrive-free understeer angle (median).
    pub ua: Degrees,
    // Variance of the ua median, deg².
    pub ua_var: f64,
    // Median lock past the peak, in ua degrees.
    #[serde(default)]
    pub overdrive: Degrees,
    pub countersteer_s: Seconds,
    pub tc_s: Seconds,
    #[serde(default)]
    pub front_push_s: Seconds,
    #[serde(default)]
    pub yaw_overshoot_s: Seconds,
    // Weighted mean positive driven-wheel slip ratio; None where unknown.
    #[serde(default)]
    pub wheelspin: Option<f64>,
    pub kerb: bool,
}

// Variance of a weighted median: (1.4826·MAD)² · π/2 / n_eff, n_eff one per CORR_S.
fn median_var(x: &[f64], w: &[f64]) -> f64 {
    let Some(med) = weighted_quantile(x, w, 0.5) else { return f64::NAN };
    let dev: Vec<f64> = x.iter().map(|v| (v - med).abs()).collect();
    let mad = weighted_quantile(&dev, w, 0.5).unwrap_or(0.0) * 1.4826;
    let n_eff = (w.iter().sum::<f64>() / (CORR_S * GRID_HZ)).max(1.0);
    (mad * mad * std::f64::consts::FRAC_PI_2 / n_eff).max(NOISE_FLOOR)
}

/* Per sample (time order, one phase): the least `ua` among this and earlier
   samples whose |a_lat| is at least this one's.  */
pub fn overdrive_free(ua: &[f64], a_lat: &[f64]) -> Vec<f64> {
    (0..ua.len())
        .map(|n| (0..=n).filter(|&m| a_lat[m].abs() >= a_lat[n].abs()).map(|m| ua[m]).fold(f64::INFINITY, f64::min))
        .collect()
}

pub fn observe(
    sig: &Signals,
    per: &SampleBalance,
    pass: &Pass,
    lap: usize,
    kerb_grid: &[bool],
) -> Vec<PhaseObs> {
    CornerPhase::ALL
        .into_iter()
        .filter_map(|phase| {
            let (sel, w): (Vec<usize>, Vec<f64>) = pass
                .idx
                .clone()
                .zip(pass.weight(phase))
                .filter(|&(i, &wt)| wt > 0.0 && per.ua_smooth[i].is_finite())
                .map(|(i, &wt)| (i, wt))
                .unzip();
            let total: f64 = w.iter().sum();
            if total < MIN_PHASE_WEIGHT {
                return None;
            }
            let pick = |xs: &[f64]| -> Vec<f64> { sel.iter().map(|&i| xs[i]).collect() };
            // Lock goes past the peak where lateral g plateaus: at the apex.
            let ua = if phase == CornerPhase::Mid { overdrive_free(&pick(&per.ua_smooth), &pick(&sig.a_lat)) } else { pick(&per.ua) };
            let overdrive: Vec<f64> = pick(&per.ua_smooth).iter().zip(&ua).map(|(s, c)| (s - c).max(0.0)).collect();
            let abs_lat: Vec<f64> = sel.iter().map(|&i| sig.a_lat[i].abs()).collect();
            let weighted_secs = |flag: &dyn Fn(usize) -> bool| {
                Seconds::new(sel.iter().zip(&w).filter(|(&i, _)| flag(i)).map(|(_, wt)| wt).sum::<f64>() * DT)
            };
            Some(PhaseObs {
                lap,
                corner: pass.corner,
                cell: BalanceCell { phase, band: pass.band },
                weight: total,
                v_min: pass.v_min,
                v_mean: MetersPerSec::new(weighted_mean(&pick(&sig.speed), &w)?),
                a_lat_mean: Gs::new(weighted_mean(&abs_lat, &w)?),
                a_lat_p95: Gs::new(weighted_quantile(&abs_lat, &w, 0.95)?),
                a_lon: Gs::new(weighted_mean(&pick(&sig.a_lon), &w)?),
                ua: Degrees::new(weighted_quantile(&ua, &w, 0.5)?),
                ua_var: median_var(&ua, &w),
                overdrive: Degrees::new(weighted_quantile(&overdrive, &w, 0.5)?),
                countersteer_s: weighted_secs(&|i| per.countersteer[i]),
                tc_s: weighted_secs(&|i| sig.tc[i]),
                front_push_s: weighted_secs(&|i| per.front_push[i]),
                yaw_overshoot_s: weighted_secs(&|i| per.yaw_overshoot[i]),
                wheelspin: {
                    let (s, sw): (Vec<f64>, Vec<f64>) =
                        sel.iter().zip(&w).filter(|(&i, _)| sig.drive_slip[i].is_finite()).map(|(&i, &wt)| (sig.drive_slip[i].max(0.0), wt)).unzip();
                    weighted_mean(&s, &sw)
                },
                kerb: sel
                    .iter()
                    .zip(&w)
                    .filter(|&(&i, _)| kerb_grid.get(i).copied().unwrap_or(false))
                    .map(|(_, wt)| wt)
                    .sum::<f64>()
                    / total
                    >= KERB_PASS_SHARE,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CellStats {
    pub cell: BalanceCell,
    pub passes: usize,
    // Overdrive-free (PhaseObs::ua).
    pub ua: Degrees,
    pub ua_se: Degrees,
    // Mean over passes of PhaseObs::overdrive.
    #[serde(default)]
    pub overdrive: Degrees,
    // Median over passes of each pass's p95 |a_lat|.
    pub a_lat_p95: Gs,
    pub v_min: MetersPerSec,
    pub a_lon: Gs,
    // Per-pass means.
    pub countersteer_s: Seconds,
    pub tc_s: Seconds,
    #[serde(default)]
    pub front_push_s: Seconds,
    #[serde(default)]
    pub yaw_overshoot_s: Seconds,
    // Mean over passes of PhaseObs::wheelspin where known.
    #[serde(default)]
    pub wheelspin: Option<f64>,
    // Total time the stint spent in this cell (phase weight × sample period).
    pub time_s: Seconds,
}

impl CellStats {
    /* Limit-saturation balance diagnosis in equivalent understeer degrees
       (+ front-saturated push, - rear-unstable oversteer, 0 neither limited).
       Independent of wheelbase and static kinematic ua offsets.  */
    pub fn limit_bias(&self) -> Degrees {
        if self.cell.phase == CornerPhase::Braking {
            return Degrees::ZERO;
        }
        // Ignore brief (< 0.04 s) turn-in transients before treating as front push,
        // and scale sustained push strongly enough to exceed the ±0.15° balance band.
        let push = (self.front_push_s.raw() - 0.04).max(0.0) * 4.0;
        let tc_excess = if self.cell.phase == CornerPhase::Exit {
            (self.tc_s.raw() - 0.15).max(0.0) * 0.5
        } else {
            0.0
        };
        let loose = 2.5 * self.countersteer_s.raw() + 0.8 * self.yaw_overshoot_s.raw() + tc_excess;
        Degrees::new((push - loose).clamp(-1.0, 1.0))
    }
}

// Random-effects pooled mean and standard error of (value, variance) pairs.
pub fn pooled_mean(y: &[f64], v: &[f64]) -> Option<(f64, f64)> {
    if y.is_empty() {
        return None;
    }
    let w: Vec<f64> = v.iter().map(|v| 1.0 / v).collect();
    let sw: f64 = w.iter().sum();
    let fixed = y.iter().zip(&w).map(|(y, w)| y * w).sum::<f64>() / sw;
    let tau2 = if y.len() > 1 {
        let q: f64 = y.iter().zip(&w).map(|(y, w)| w * (y - fixed).powi(2)).sum();
        let c = sw - w.iter().map(|w| w * w).sum::<f64>() / sw;
        if c > 0.0 { ((q - (y.len() - 1) as f64) / c).max(0.0) } else { 0.0 }
    } else {
        0.0
    }
    .max(TAU2_MIN);
    let w2: Vec<f64> = v.iter().map(|v| 1.0 / (v + tau2)).collect();
    let sw2: f64 = w2.iter().sum();
    let m = y.iter().zip(&w2).map(|(y, w)| y * w).sum::<f64>() / sw2;
    Some((m, (1.0 / sw2).sqrt()))
}

pub fn aggregate<'a>(obs: impl IntoIterator<Item = &'a PhaseObs> + Clone) -> Vec<CellStats> {
    BalanceCell::all()
        .filter_map(|cell| {
            let sel: Vec<&PhaseObs> = obs.clone().into_iter().filter(|o| o.cell == cell).collect();
            let col = |f: &dyn Fn(&PhaseObs) -> f64| -> Vec<f64> { sel.iter().map(|o| f(o)).collect() };
            let (ua, se) = pooled_mean(&col(&|o| o.ua.raw()), &col(&|o| o.ua_var))?;
            Some(CellStats {
                cell,
                passes: sel.len(),
                ua: Degrees::new(ua),
                ua_se: Degrees::new(se),
                overdrive: Degrees::new(mean(&col(&|o| o.overdrive.raw()))?),
                a_lat_p95: Gs::new(median(&col(&|o| o.a_lat_p95.raw()))?),
                v_min: MetersPerSec::new(median(&col(&|o| o.v_min.raw()))?),
                a_lon: Gs::new(weighted_mean(&col(&|o| o.a_lon.raw()), &col(&|o| o.weight))?),
                countersteer_s: Seconds::new(mean(&col(&|o| o.countersteer_s.raw()))?),
                tc_s: Seconds::new(mean(&col(&|o| o.tc_s.raw()))?),
                front_push_s: Seconds::new(mean(&col(&|o| o.front_push_s.raw()))?),
                yaw_overshoot_s: Seconds::new(mean(&col(&|o| o.yaw_overshoot_s.raw()))?),
                wheelspin: mean(&sel.iter().filter_map(|o| o.wheelspin).collect::<Vec<_>>()),
                time_s: Seconds::new(col(&|o| o.weight).iter().sum::<f64>() * DT),
            })
        })
        .collect()
}
