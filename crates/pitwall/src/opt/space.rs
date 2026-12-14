/* The mechanical search space in the game's own click indices.
   Each Dim ties the keys that move together (per-wheel settings per axle)
   and allows indices minValue ..= maxValue − 1.  A proposal moves a Dim at
   most `reach` clicks from the stint's setup; fine racks (ride heights, diff
   preload) reach a share of the rack instead.  Locked keys, settings the car
   lacks, and GT3 front ride height (always at its minimum, never searched)
   are not dimensions.  Rule-fixed keys are applied to every candidate,
   including the unmoved one, so predictions include the rules' effect.

   Index direction is taken as the physical direction (a higher index is
   stiffer / higher / more), except brake balance, whose index runs rearward;
   CarSetup::mechanical_vector maps both onto the model's conventions.  */

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::chassis::CarClass;
use crate::setup::{CarSetup, MechanicalSetup};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DimKind {
    FrontWing,
    RearWing,
    RideHeightFront,
    RideHeightRear,
    ArbFront,
    ArbRear,
    SpringFront,
    SpringRear,
    ToeFront,
    ToeRear,
    SlowBumpFront,
    SlowBumpRear,
    SlowReboundFront,
    SlowReboundRear,
    DiffPreload,
    DiffPower,
    DiffCoast,
    BrakeBias,
    TcMap,
    TcCut,
    TcSlip,
}

impl DimKind {
    // Front wing acts as an aero-balance lever; rear wing shifts aero balance
    // and total downforce, balanced in solve.rs against a straight-line drag cost.
    pub const ALL: [Self; 21] = [
        Self::FrontWing,
        Self::RearWing,
        Self::RideHeightFront,
        Self::RideHeightRear,
        Self::ArbFront,
        Self::ArbRear,
        Self::SpringFront,
        Self::SpringRear,
        Self::ToeFront,
        Self::ToeRear,
        Self::SlowBumpFront,
        Self::SlowBumpRear,
        Self::SlowReboundFront,
        Self::SlowReboundRear,
        Self::DiffPreload,
        Self::DiffPower,
        Self::DiffCoast,
        Self::BrakeBias,
        Self::TcMap,
        Self::TcCut,
        Self::TcSlip,
    ];

    pub const fn keys(self) -> &'static [&'static str] {
        match self {
            Self::FrontWing => &["VM_FRONT_WING"],
            Self::RearWing => &["VM_REAR_WING"],
            Self::RideHeightFront => &["WM_RIDEHEIGHT-W_FL", "WM_RIDEHEIGHT-W_FR"],
            Self::RideHeightRear => &["WM_RIDEHEIGHT-W_RL", "WM_RIDEHEIGHT-W_RR"],
            Self::ArbFront => &["VM_FRONT_ANTISWAY"],
            Self::ArbRear => &["VM_REAR_ANTISWAY"],
            Self::SpringFront => &["WM_SPRING-W_FL", "WM_SPRING-W_FR"],
            Self::SpringRear => &["WM_SPRING-W_RL", "WM_SPRING-W_RR"],
            Self::ToeFront => &["VM_FRONT_TOEIN"],
            Self::ToeRear => &["VM_REAR_TOEIN"],
            Self::SlowBumpFront => &["WM_SLOWBUMP-W_FL", "WM_SLOWBUMP-W_FR"],
            Self::SlowBumpRear => &["WM_SLOWBUMP-W_RL", "WM_SLOWBUMP-W_RR"],
            Self::SlowReboundFront => &["WM_SLOWREBOUND-W_FL", "WM_SLOWREBOUND-W_FR"],
            Self::SlowReboundRear => &["WM_SLOWREBOUND-W_RL", "WM_SLOWREBOUND-W_RR"],
            Self::DiffPreload => &["VM_DIFF_PRELOAD"],
            Self::DiffPower => &["VM_DIFF_POWER"],
            Self::DiffCoast => &["VM_DIFF_COAST"],
            Self::BrakeBias => &["VM_BRAKE_BALANCE"],
            Self::TcMap => &["VM_TRACTIONCONTROLMAP"],
            Self::TcCut => &["VM_TRACTIONCONTROLPOWERCUTMAP"],
            Self::TcSlip => &["VM_TRACTIONCONTROLSLIPANGLEMAP"],
        }
    }

    // Clicks one proposal may move this setting.
    pub const fn reach(self) -> i32 {
        match self {
            Self::FrontWing
            | Self::RearWing
            | Self::ArbFront
            | Self::ArbRear
            | Self::SpringFront
            | Self::SpringRear
            | Self::ToeFront
            | Self::ToeRear
            | Self::DiffPower
            | Self::DiffCoast
            | Self::TcMap
            | Self::TcCut
            | Self::TcSlip => 1,
            Self::RideHeightFront
            | Self::RideHeightRear
            | Self::SlowBumpFront
            | Self::SlowBumpRear
            | Self::SlowReboundFront
            | Self::SlowReboundRear
            | Self::DiffPreload => 2,
            Self::BrakeBias => 4,
        }
    }

    // Racks whose click is a fine physical increment (1 mm, 1-5 Nm): a fixed
    // click reach would make them unable to move a meaningful amount.
    const fn fine_rack(self) -> bool {
        matches!(self, Self::RideHeightFront | Self::RideHeightRear | Self::DiffPreload)
    }

    pub const fn is_roll_stiffness(self) -> bool {
        matches!(self, Self::ArbFront | Self::ArbRear | Self::SpringFront | Self::SpringRear)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::FrontWing => "front wing",
            Self::RearWing => "rear wing",
            Self::RideHeightFront => "front ride height",
            Self::RideHeightRear => "rear ride height",
            Self::ArbFront => "front anti-roll bar",
            Self::ArbRear => "rear anti-roll bar",
            Self::SpringFront => "front springs",
            Self::SpringRear => "rear springs",
            Self::ToeFront => "front toe",
            Self::ToeRear => "rear toe",
            Self::SlowBumpFront => "front slow bump",
            Self::SlowBumpRear => "rear slow bump",
            Self::SlowReboundFront => "front slow rebound",
            Self::SlowReboundRear => "rear slow rebound",
            Self::DiffPreload => "diff preload",
            Self::DiffPower => "diff power ramp",
            Self::DiffCoast => "diff coast ramp",
            Self::BrakeBias => "brake bias",
            Self::TcMap => "TC map",
            Self::TcCut => "TC cut",
            Self::TcSlip => "TC slip",
        }
    }

    #[inline]
    pub(crate) fn set_fraction(self, mv: &mut MechanicalSetup, frac: f64) {
        match self {
            Self::FrontWing => mv.front_wing = frac,
            Self::RearWing => mv.wing = frac,
            Self::RideHeightFront => mv.ride_height.front = frac,
            Self::RideHeightRear => mv.ride_height.rear = frac,
            Self::ArbFront => mv.arb.front = frac,
            Self::ArbRear => mv.arb.rear = frac,
            Self::SpringFront => mv.spring.front = frac,
            Self::SpringRear => mv.spring.rear = frac,
            Self::ToeFront => mv.toe.front = frac,
            Self::ToeRear => mv.toe.rear = frac,
            Self::SlowBumpFront => mv.slow_bump.front = frac,
            Self::SlowBumpRear => mv.slow_bump.rear = frac,
            Self::SlowReboundFront => mv.slow_rebound.front = frac,
            Self::SlowReboundRear => mv.slow_rebound.rear = frac,
            Self::DiffPreload => mv.diff_preload = frac,
            Self::DiffPower => mv.diff_power = frac,
            Self::DiffCoast => mv.diff_coast = frac,
            // LMU's brake balance index runs rearward (higher index = less front bias).
            Self::BrakeBias => mv.brake_bias = 1.0 - frac,
            Self::TcMap => mv.tc.map = frac,
            Self::TcCut => mv.tc.cut = frac,
            Self::TcSlip => mv.tc.slip = frac,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct KeyRange {
    min: i32,
    hi: i32,
}

impl KeyRange {
    #[inline]
    fn fraction(self, v: i32) -> f64 {
        f64::from(v.clamp(self.min, self.hi) - self.min) / f64::from(self.hi - self.min)
    }
}

// LMU brake balance steps rearward by 0.25% per click on GT3 racks (>45 clicks)
// and ~0.45% per click on LMP2/Hypercar racks (<=45 clicks).
#[inline]
fn brake_bias_step(steps: i32) -> f64 {
    if steps <= 45 { 0.0045 } else { 0.0025 }
}

// LMU diff preload steps are 1 Nm on fine GT3 racks (>100 clicks), 5 Nm on
// coarse GT3/LMP2/Hypercar racks (10..=100 clicks), and ~20 Nm on short racks.
#[inline]
fn diff_preload_nm_step(steps: i32) -> f64 {
    if steps > 100 {
        1.0
    } else if steps >= 10 {
        5.0
    } else {
        20.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Dim {
    pub kind: DimKind,
    pub lo: i32,
    pub hi: i32,
    pub base: i32,
}

// Share of a fine rack one proposal may move (8 clicks on a 50-click ride height).
const FINE_RACK_REACH: f64 = 0.15;

impl Dim {
    // Clicks one proposal may move this Dim: the kind's reach, widened on fine racks.
    pub fn reach(&self) -> i32 {
        let k = self.kind.reach();
        if self.kind.fine_rack() {
            k.max((FINE_RACK_REACH * f64::from(self.hi - self.lo)).round() as i32)
        } else {
            k
        }
    }

    #[inline]
    pub fn clamp(&self, index: i32) -> i32 {
        let r = self.reach();
        index.clamp(self.lo.max(self.base - r), self.hi.min(self.base + r))
    }
}

#[derive(Debug, Clone)]
pub struct Space {
    // The stint's setup as driven: the anchor of every prediction.
    pub setup: CarSetup,
    pub dims: Vec<Dim>,
    // (key, index) set by deterministic rules on every candidate.
    pub fixed: Vec<(String, i32)>,
    driven_mv: MechanicalSetup,
    fixed_mv: MechanicalSetup,
    ranges: Vec<(KeyRange, Option<KeyRange>)>,
}

// Click index per Dim, aligned with Space::dims.
pub type Candidate = Vec<i32>;

impl Space {
    pub fn new(setup: &CarSetup, class: CarClass, locks: &BTreeSet<String>) -> Self {
        let mut dims = Vec::new();
        let mut ranges = Vec::new();
        for kind in DimKind::ALL
            .into_iter()
            .filter(|k| !(class.front_ride_height_at_min() && *k == DimKind::RideHeightFront))
        {
            let Some(params): Option<Vec<_>> = kind.keys().iter().map(|k| setup.params.get(*k)).collect() else {
                continue;
            };
            if params.iter().any(|p| !p.adjustable()) || kind.keys().iter().any(|k| locks.contains(*k)) {
                continue;
            }
            let base = (params.iter().map(|p| f64::from(p.value)).sum::<f64>() / params.len() as f64).round() as i32;
            let r0 = KeyRange { min: params[0].min, hi: params[0].max_exclusive - 1 };
            let r1 = params.get(1).map(|p| KeyRange { min: p.min, hi: p.max_exclusive - 1 });
            dims.push(Dim { kind, lo: r0.min, hi: r0.hi, base });
            ranges.push((r0, r1));
        }
        let driven_mv = setup.mechanical_vector();
        Self { setup: setup.clone(), dims, fixed: Vec::new(), driven_mv, fixed_mv: driven_mv, ranges }
    }

    pub fn with_fixed(mut self, fixed: Vec<(String, i32)>) -> Self {
        let mut out = self.setup.clone();
        for (key, v) in &fixed {
            out.set_value(key, *v);
        }
        self.fixed_mv = out.mechanical_vector();
        self.fixed = fixed;
        self
    }

    #[inline]
    pub fn driven_mechanical(&self) -> MechanicalSetup {
        self.driven_mv
    }

    pub fn base(&self) -> Candidate {
        self.dims.iter().map(|d| d.base).collect()
    }

    pub fn apply(&self, cand: &[i32]) -> CarSetup {
        let mut out = self.setup.clone();
        for (key, v) in &self.fixed {
            out.set_value(key, *v);
        }
        for (d, &v) in self.dims.iter().zip(cand) {
            for key in d.kind.keys() {
                out.set_value(key, v);
            }
        }
        out
    }

    #[inline]
    pub fn mechanical(&self, cand: &[i32]) -> MechanicalSetup {
        let mut mv = self.fixed_mv;
        for ((d, &(r0, r1)), &v) in self.dims.iter().zip(&self.ranges).zip(cand) {
            let frac = match r1 {
                Some(r1) => 0.5 * (r0.fraction(v) + r1.fraction(v)),
                None => r0.fraction(v),
            };
            d.kind.set_fraction(&mut mv, frac);
            // Keep physical units (mm, N/mm, Nm, front brake share, detached ARB) in sync
            // across click moves so candidate deltas stay continuous without falling off
            // the label-parsed coordinate system mid-search.
            match d.kind {
                DimKind::RideHeightFront => {
                    if let Some(mm) = mv.ride_height_mm.front.as_mut() {
                        *mm += f64::from(v - d.base);
                    }
                }
                DimKind::RideHeightRear => {
                    if let Some(mm) = mv.ride_height_mm.rear.as_mut() {
                        *mm += f64::from(v - d.base);
                    }
                }
                DimKind::SpringFront if v != d.base => {
                    if let Some(k) = mv.spring_n_mm.front.as_mut() {
                        *k *= (0.65 * (frac - self.fixed_mv.spring.front)).exp();
                    }
                }
                DimKind::SpringRear if v != d.base => {
                    if let Some(k) = mv.spring_n_mm.rear.as_mut() {
                        *k *= (0.65 * (frac - self.fixed_mv.spring.rear)).exp();
                    }
                }
                DimKind::ArbFront => {
                    mv.arb_detached.front = v == d.lo && self.fixed_mv.arb_detached.front;
                }
                DimKind::ArbRear => {
                    mv.arb_detached.rear = v == d.lo && self.fixed_mv.arb_detached.rear;
                }
                DimKind::BrakeBias if v != d.base => {
                    if let Some(f) = mv.brake_bias_front.as_mut() {
                        *f = (*f - brake_bias_step(r0.hi - r0.min) * f64::from(v - d.base)).clamp(0.30, 0.75);
                    }
                }
                DimKind::DiffPreload if v != d.base => {
                    if let Some(nm) = mv.diff_preload_nm.as_mut() {
                        *nm = (*nm + diff_preload_nm_step(r0.hi - r0.min) * f64::from(v - d.base)).max(0.0);
                    }
                }
                _ => {}
            }
        }
        mv
    }

    // Visits candidates one or two single-click moves away from `from`, reusing a stack buffer.
    pub(crate) fn for_each_neighbour(&self, from: &[i32], mut f: impl FnMut(&[i32])) {
        assert!(self.dims.len() <= DimKind::ALL.len());
        let mut singles = [(0usize, 0i32); DimKind::ALL.len() * 2];
        let mut n_singles = 0usize;
        for (i, d) in self.dims.iter().enumerate() {
            for s in [-1, 1] {
                if d.clamp(from[i] + s) != from[i] {
                    singles[n_singles] = (i, s);
                    n_singles += 1;
                }
            }
        }
        let mut buf = [0i32; DimKind::ALL.len()];
        let n = from.len();
        buf[..n].copy_from_slice(from);
        for &(i, s) in &singles[..n_singles] {
            let orig = buf[i];
            buf[i] = self.dims[i].clamp(orig + s);
            f(&buf[..n]);
            // Fine racks (brake bias, diff preload, ride height) need multi-click
            // single-dim jumps so a 1-click step does not lose to DIM_COST.
            let reach = self.dims[i].reach();
            if reach >= 2 {
                let half = reach / 2;
                if half >= 2 {
                    let mid = self.dims[i].clamp(orig + s * half);
                    if mid != buf[i] && mid != orig {
                        buf[i] = mid;
                        f(&buf[..n]);
                    }
                }
                let full = self.dims[i].clamp(orig + s * reach);
                if full != buf[i] && full != orig {
                    buf[i] = full;
                    f(&buf[..n]);
                }
            }
            buf[i] = orig;
        }
        for a in 0..n_singles {
            let (ia, sa) = singles[a];
            let orig_a = buf[ia];
            buf[ia] = self.dims[ia].clamp(orig_a + sa);
            for &(ib, sb) in &singles[a + 1..n_singles] {
                if ib == ia {
                    continue;
                }
                let orig_b = buf[ib];
                buf[ib] = self.dims[ib].clamp(orig_b + sb);
                f(&buf[..n]);
                buf[ib] = orig_b;
            }
            buf[ia] = orig_a;
        }
    }

    // Candidates one or two single-click moves away from `from`, within reach.
    pub fn neighbours(&self, from: &[i32]) -> Vec<Candidate> {
        let mut out = Vec::new();
        self.for_each_neighbour(from, |c| out.push(c.to_vec()));
        out
    }
}
