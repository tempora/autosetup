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

use crate::chassis::{Axle, BalanceCell, CornerPhase};
use crate::metrics::corners::Pass;
use crate::metrics::signals::{Signals, SteeringGeometry, DT, GRID_HZ};
use crate::metrics::stats::{mean, median, quantile, sign, weighted_mean, weighted_quantile};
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
// flagged as on-kerb; brief apex kerb grazes are masked out sample-by-sample.
const KERB_PASS_SHARE: f64 = 0.50;
// Cornering passes below this share of the stint's 90th-percentile lateral g
// are flat-out kinks rather than grip-limited corners.
const LIMIT_LAT_SHARE: f64 = 0.65;
const MIN_LIMIT_LAT_G: f64 = 0.60;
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
    pub abs_s: Seconds,
    #[serde(default)]
    pub front_push_s: Seconds,
    #[serde(default)]
    pub yaw_overshoot_s: Seconds,
    #[serde(default)]
    pub front_bumpstop_s: Seconds,
    #[serde(default)]
    pub rear_bumpstop_s: Seconds,
    #[serde(default)]
    pub travel: Axle<Option<CellTravel>>,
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
    bumpstop_grid: &[Axle<bool>],
    travel_grid: &[Axle<(f64, f64)>],
    wall_detected: Axle<bool>,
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
            let kerb_w: f64 = sel
                .iter()
                .zip(&w)
                .filter(|&(&i, _)| kerb_grid.get(i).copied().unwrap_or(false))
                .map(|(_, wt)| wt)
                .sum();
            let (clean_sel, clean_w): (Vec<usize>, Vec<f64>) = sel
                .iter()
                .zip(&w)
                .filter(|&(&i, _)| !kerb_grid.get(i).copied().unwrap_or(false))
                .map(|(&i, &wt)| (i, wt))
                .unzip();
            let clean_total: f64 = clean_w.iter().sum();
            let kerb = kerb_w / total >= KERB_PASS_SHARE || clean_total < MIN_PHASE_WEIGHT;
            // Exclude brief apex kerb-graze samples from tarmac balance metrics so
            // real corners are kept without kerb bumps biasing ua.
            let (bal_sel, bal_w) = if !kerb { (&clean_sel, &clean_w) } else { (&sel, &w) };

            let pick_all = |xs: &[f64]| -> Vec<f64> { sel.iter().map(|&i| xs[i]).collect() };
            let pick_bal = |xs: &[f64]| -> Vec<f64> { bal_sel.iter().map(|&i| xs[i]).collect() };
            let ua_smooth_bal = pick_bal(&per.ua_smooth);
            // Lock goes past the peak where lateral g plateaus: at the apex.
            let ua = if phase == CornerPhase::Mid {
                overdrive_free(&ua_smooth_bal, &pick_bal(&sig.a_lat))
            } else {
                pick_bal(&per.ua)
            };
            let overdrive: Vec<f64> = ua_smooth_bal.iter().zip(&ua).map(|(s, c)| (s - c).max(0.0)).collect();
            let abs_lat: Vec<f64> = bal_sel.iter().map(|&i| sig.a_lat[i].abs()).collect();
            let weighted_secs = |indices: &[usize], weights: &[f64], flag: &dyn Fn(usize) -> bool| {
                Seconds::new(indices.iter().zip(weights).filter(|(&i, _)| flag(i)).map(|(_, wt)| wt).sum::<f64>() * DT)
            };
            // Floor ua_var at the pre-clamp variance so an overdrive_free plateau
            // cannot collapse MAD to zero and dominate pooled_mean.
            let ua_var = median_var(&ua, bal_w).max(median_var(&ua_smooth_bal, bal_w));
            let travel_for = |pick: fn(&Axle<(f64, f64)>) -> (f64, f64), wd: bool| -> Option<CellTravel> {
                let (mut hs, mut ds) = (Vec::new(), Vec::new());
                for &i in bal_sel {
                    if let Some(a) = travel_grid.get(i) {
                        let (h, d) = pick(a);
                        if h.is_finite() && d.is_finite() {
                            hs.push(h);
                            ds.push(d);
                        }
                    }
                }
                CellTravel::from_samples(&hs, &ds, wd)
            };
            let travel = Axle::new(
                travel_for(|a| a.front, wall_detected.front),
                travel_for(|a| a.rear, wall_detected.rear),
            );
            Some(PhaseObs {
                lap,
                corner: pass.corner,
                cell: BalanceCell { phase, band: pass.band },
                weight: total,
                v_min: pass.v_min,
                v_mean: MetersPerSec::new(weighted_mean(&pick_all(&sig.speed), &w)?),
                a_lat_mean: Gs::new(weighted_mean(&abs_lat, bal_w)?),
                a_lat_p95: Gs::new(weighted_quantile(&abs_lat, bal_w, 0.95)?),
                a_lon: Gs::new(weighted_mean(&pick_all(&sig.a_lon), &w)?),
                ua: Degrees::new(weighted_quantile(&ua, bal_w, 0.5)?),
                ua_var,
                overdrive: Degrees::new(weighted_quantile(&overdrive, bal_w, 0.5)?),
                countersteer_s: weighted_secs(&sel, &w, &|i| per.countersteer[i]),
                tc_s: weighted_secs(&sel, &w, &|i| sig.tc[i]),
                abs_s: weighted_secs(&sel, &w, &|i| sig.abs[i]),
                front_push_s: weighted_secs(bal_sel, bal_w, &|i| per.front_push[i]),
                yaw_overshoot_s: weighted_secs(bal_sel, bal_w, &|i| per.yaw_overshoot[i]),
                front_bumpstop_s: weighted_secs(&sel, &w, &|i| bumpstop_grid.get(i).is_some_and(|b| b.front)),
                rear_bumpstop_s: weighted_secs(&sel, &w, &|i| bumpstop_grid.get(i).is_some_and(|b| b.rear)),
                travel,
                wheelspin: {
                    let (s, sw): (Vec<f64>, Vec<f64>) =
                        sel.iter().zip(&w).filter(|(&i, _)| sig.drive_slip[i].is_finite()).map(|(&i, &wt)| (sig.drive_slip[i].max(0.0), wt)).unzip();
                    weighted_mean(&s, &sw)
                },
                kerb,
            })
        })
        .collect()
}

// Compact per-axle outside-wheel travel distribution inside a corner cell:
// headroom_mm holds [p10, p25, p50, p75, p90] of min(thr_l - z_l, thr_r - z_r)
// in mm (<= 0 when on the bumpstop wall); dyn_mm is p75 dynamic compression
// above static sag z0 (mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CellTravel {
    pub headroom_mm: [f64; 5],
    pub dyn_mm: f64,
    pub wall_detected: bool,
}

impl CellTravel {
    pub fn from_samples(headroom: &[f64], dyn_mm: &[f64], wall_detected: bool) -> Option<Self> {
        if headroom.len() < 10 || dyn_mm.len() < 10 {
            return None;
        }
        Some(Self {
            headroom_mm: [
                quantile(headroom, 0.10)?,
                quantile(headroom, 0.25)?,
                quantile(headroom, 0.50)?,
                quantile(headroom, 0.75)?,
                quantile(headroom, 0.90)?,
            ],
            dyn_mm: quantile(dyn_mm, 0.75)?,
            wall_detected,
        })
    }

    // Smooth piecewise-linear CDF of P(headroom + shift <= 0) over the 5 stored quantiles.
    pub fn cdf_at(&self, shift_mm: f64) -> f64 {
        const QS: [f64; 5] = [0.10, 0.25, 0.50, 0.75, 0.90];
        let target = -shift_mm;
        let h = self.headroom_mm;
        if target <= h[0] {
            let slope = (QS[1] - QS[0]) / (h[1] - h[0]).max(0.5);
            (QS[0] * ((target - h[0]) * slope / QS[0]).exp()).clamp(0.0, QS[0])
        } else if target >= h[4] {
            let slope = (QS[4] - QS[3]) / (h[4] - h[3]).max(0.5);
            (1.0 - (1.0 - QS[4]) * (-(target - h[4]) * slope / (1.0 - QS[4])).exp()).clamp(QS[4], 1.0)
        } else {
            for k in 0..4 {
                if target >= h[k] && target <= h[k + 1] {
                    let frac = if (h[k + 1] - h[k]).abs() > 1e-6 {
                        (target - h[k]) / (h[k + 1] - h[k])
                    } else {
                        0.5
                    };
                    return (QS[k] + frac * (QS[k + 1] - QS[k])).clamp(0.0, 1.0);
                }
            }
            0.5
        }
    }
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
    pub abs_s: Seconds,
    #[serde(default)]
    pub front_push_s: Seconds,
    #[serde(default)]
    pub yaw_overshoot_s: Seconds,
    #[serde(default)]
    pub front_bumpstop_s: Seconds,
    #[serde(default)]
    pub rear_bumpstop_s: Seconds,
    // Compact per-axle outside-wheel travel distribution for kinematic bumpstop predictions.
    #[serde(default)]
    pub travel: Axle<Option<CellTravel>>,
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

    // Share of each pass's duration spent on the front / rear corner bumpstops (0.0..1.0).
    pub fn bumpstop_share(&self) -> Axle<f64> {
        let pass_s = if self.passes > 0 { self.time_s.raw() / self.passes as f64 } else { 0.0 };
        if pass_s <= 1e-6 {
            return Axle::new(0.0, 0.0);
        }
        Axle::new(
            (self.front_bumpstop_s.raw() / pass_s).clamp(0.0, 1.0),
            (self.rear_bumpstop_s.raw() / pass_s).clamp(0.0, 1.0),
        )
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
    let all: Vec<&PhaseObs> = obs.into_iter().collect();
    // Stint cornering lateral-g benchmark so flat-out non-limit kinks do not
    // masquerade as oversteery corners.
    let corner_lats: Vec<f64> = all
        .iter()
        .filter(|o| o.cell.phase != CornerPhase::Braking)
        .map(|o| o.a_lat_p95.raw())
        .filter(|v| v.is_finite())
        .collect();
    let min_lat_g = quantile(&corner_lats, 0.90)
        .map(|p90| (LIMIT_LAT_SHARE * p90).max(MIN_LIMIT_LAT_G))
        .unwrap_or(0.0);

    BalanceCell::all()
        .filter_map(|cell| {
            let sel: Vec<&PhaseObs> = all
                .iter()
                .copied()
                .filter(|o| {
                    o.cell == cell
                        && (cell.phase == CornerPhase::Braking || o.a_lat_p95.raw() >= min_lat_g)
                })
                .collect();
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
                abs_s: Seconds::new(mean(&col(&|o| o.abs_s.raw()))?),
                front_push_s: Seconds::new(mean(&col(&|o| o.front_push_s.raw()))?),
                yaw_overshoot_s: Seconds::new(mean(&col(&|o| o.yaw_overshoot_s.raw()))?),
                front_bumpstop_s: Seconds::new(mean(&col(&|o| o.front_bumpstop_s.raw()))?),
                rear_bumpstop_s: Seconds::new(mean(&col(&|o| o.rear_bumpstop_s.raw()))?),
                travel: Axle::new(
                    pool_travel(sel.iter().filter_map(|o| o.travel.front)),
                    pool_travel(sel.iter().filter_map(|o| o.travel.rear)),
                ),
                wheelspin: mean(&sel.iter().filter_map(|o| o.wheelspin).collect::<Vec<_>>()),
                time_s: Seconds::new(col(&|o| o.weight).iter().sum::<f64>() * DT),
            })
        })
        .collect()
}

fn pool_travel(items: impl Iterator<Item = CellTravel>) -> Option<CellTravel> {
    let list: Vec<CellTravel> = items.collect();
    if list.is_empty() {
        return None;
    }
    let n = list.len() as f64;
    let mut headroom_mm = [0.0; 5];
    for k in 0..5 {
        headroom_mm[k] = list.iter().map(|t| t.headroom_mm[k]).sum::<f64>() / n;
    }
    let dyn_mm = list.iter().map(|t| t.dyn_mm).sum::<f64>() / n;
    let wall_detected = list.iter().any(|t| t.wall_detected);
    Some(CellTravel { headroom_mm, dyn_mm, wall_detected })
}
