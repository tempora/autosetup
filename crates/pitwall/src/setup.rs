/* LMU CarSetup JSON parser and normalized mechanical setup vector.
   LMU stores parameters flat at the top level with inclusive minValue and
   exclusive maxValue (total selectable steps = maxValue - minValue).
   MechanicalSetup projects adjustable parameters onto [0.0, 1.0].  */

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chassis::Axle;

#[derive(Debug, Error)]
pub enum SetupError {
    #[error("failed to parse LMU CarSetup JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),
}

// LMU stores min inclusive and max_exclusive as step count upper bound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupParam {
    pub value: i32,
    pub min: i32,
    pub max_exclusive: i32,
    pub available: bool,
    pub text: String,
}

impl SetupParam {
    #[inline]
    pub fn steps(&self) -> i32 {
        (self.max_exclusive - self.min).max(0)
    }

    #[inline]
    pub fn adjustable(&self) -> bool {
        self.available && self.steps() > 1
    }

    #[inline]
    pub fn fraction(&self) -> f64 {
        let steps = self.steps();
        if steps <= 1 {
            0.0
        } else {
            f64::from(self.value - self.min) / f64::from(steps - 1)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CarSetup {
    pub params: BTreeMap<String, SetupParam>,
}

impl CarSetup {
    pub fn from_lmu_json(raw: &str) -> Result<Self, SetupError> {
        let root: serde_json::Value = serde_json::from_str(raw)?;
        let mut params = BTreeMap::new();
        if let Some(entries) = root.as_object() {
            for (key, val) in entries {
                if let Some(p) = parse_param(val) {
                    params.insert(key.clone(), p);
                }
            }
        }
        Ok(Self { params })
    }

    /* Stable id of the car model: identical for every livery of the same car,
       different once parameter ranges differ (other car, BoP or upgrade).
       FNV-1a 64 over sorted "key:min:max" of available parameters.  */
    pub fn signature(&self) -> String {
        let mut parts: Vec<String> = self
            .params
            .iter()
            .filter(|(_, p)| p.available)
            .map(|(k, p)| format!("{k}:{}:{}", p.min, p.max_exclusive))
            .collect();
        parts.sort();
        fnv1a64_hex(parts.join("|").as_bytes())
    }

    // Sets a parameter's index, clamped to its selectable range; false if absent.
    pub fn set_value(&mut self, key: &str, value: i32) -> bool {
        match self.params.get_mut(key) {
            Some(p) => {
                p.value = value.clamp(p.min, (p.max_exclusive - 1).max(p.min));
                true
            }
            None => false,
        }
    }

    pub fn fraction(&self, key: &str) -> Option<f64> {
        self.params.get(key).map(SetupParam::fraction)
    }

    pub fn pair_fraction(&self, left: &str, right: &str) -> Option<f64> {
        match (self.fraction(left), self.fraction(right)) {
            (Some(l), Some(r)) => Some(0.5 * (l + r)),
            (Some(v), None) | (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }

    // Physical ride height in mm when the setup label reports a length (e.g. "5.0 cm").
    pub fn pair_length_mm(&self, left: &str, right: &str) -> Option<f64> {
        let one = |k: &str| parse_length_mm(&self.params.get(k)?.text);
        match (one(left), one(right)) {
            (Some(l), Some(r)) => Some(0.5 * (l + r)),
            (Some(v), None) | (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }

    // Physical spring rate in N/mm when the setup label reports units (N/mm, N/cm, lbf/in).
    pub fn pair_spring_n_mm(&self, left: &str, right: &str) -> Option<f64> {
        let one = |k: &str| parse_spring_n_mm(&self.params.get(k)?.text);
        match (one(left), one(right)) {
            (Some(l), Some(r)) => Some(0.5 * (l + r)),
            (Some(v), None) | (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }

    // Physical corner packer thickness in mm (LMU corner packers step 1 mm = 0.1 cm).
    pub fn pair_packer_mm(&self, left: &str, right: &str) -> f64 {
        let one = |k: &str| -> Option<f64> {
            let p = self.params.get(k)?;
            parse_length_mm(&p.text).or_else(|| Some(f64::from(p.value - p.min)))
        };
        match (one(left), one(right)) {
            (Some(l), Some(r)) => 0.5 * (l + r),
            (Some(v), None) | (None, Some(v)) => v,
            (None, None) => 0.0,
        }
    }

    // Physical camber angle (deg, negative = top tilted inward) when the label carries angle units.
    pub fn pair_camber_deg(&self, left: &str, right: &str) -> Option<f64> {
        let one = |k: &str| parse_angle_deg(&self.params.get(k)?.text);
        match (one(left), one(right)) {
            (Some(l), Some(r)) => Some(0.5 * (l + r)),
            (Some(v), None) | (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }

    // Whether an anti-roll bar is currently detached (click at minimum with a detached label).
    pub fn is_arb_detached(&self, key: &str) -> bool {
        self.params.get(key).is_some_and(|p| p.value == p.min && text_is_detached(&p.text))
    }

    // Adjustable third-spring fraction on an axle, None when the car lacks one.
    fn adjustable_third(&self, key: &str) -> Option<f64> {
        self.params
            .get(key)
            .filter(|p| p.adjustable() && !p.text.eq_ignore_ascii_case("n/a"))
            .map(SetupParam::fraction)
    }

    pub fn mechanical_vector(&self) -> MechanicalSetup {
        let brake_bias_front = self
            .params
            .get("VM_BRAKE_BALANCE")
            .and_then(|p| parse_brake_bias_front(&p.text));
        let diff_preload_nm = self
            .params
            .get("VM_DIFF_PRELOAD")
            .and_then(|p| parse_torque_nm(&p.text));
        let is_awd = self
            .params
            .get("VM_FRONT_DIFF_POWER")
            .and_then(|p| parse_first_number(&p.text))
            .is_some_and(|v| v > 0.0);
        MechanicalSetup {
            spring: Axle::new(
                self.pair_fraction("WM_SPRING-W_FL", "WM_SPRING-W_FR")
                    .unwrap_or(0.5),
                self.pair_fraction("WM_SPRING-W_RL", "WM_SPRING-W_RR")
                    .unwrap_or(0.5),
            ),
            spring_n_mm: Axle::new(
                self.pair_spring_n_mm("WM_SPRING-W_FL", "WM_SPRING-W_FR"),
                self.pair_spring_n_mm("WM_SPRING-W_RL", "WM_SPRING-W_RR"),
            ),
            third_spring: Axle::new(
                self.adjustable_third("VM_FRONT_3RD_SPRING"),
                self.adjustable_third("VM_REAR_3RD_SPRING"),
            ),
            arb: Axle::new(
                self.fraction("VM_FRONT_ANTISWAY").unwrap_or(0.5),
                self.fraction("VM_REAR_ANTISWAY").unwrap_or(0.5),
            ),
            arb_detached: Axle::new(
                self.is_arb_detached("VM_FRONT_ANTISWAY"),
                self.is_arb_detached("VM_REAR_ANTISWAY"),
            ),
            ride_height: Axle::new(
                self.pair_fraction("WM_RIDEHEIGHT-W_FL", "WM_RIDEHEIGHT-W_FR")
                    .unwrap_or(0.5),
                self.pair_fraction("WM_RIDEHEIGHT-W_RL", "WM_RIDEHEIGHT-W_RR")
                    .unwrap_or(0.5),
            ),
            ride_height_mm: Axle::new(
                self.pair_length_mm("WM_RIDEHEIGHT-W_FL", "WM_RIDEHEIGHT-W_FR"),
                self.pair_length_mm("WM_RIDEHEIGHT-W_RL", "WM_RIDEHEIGHT-W_RR"),
            ),
            wing: self
                .params
                .get("VM_REAR_WING")
                .filter(|p| p.adjustable())
                .map_or(0.5, SetupParam::fraction),
            front_wing: self
                .params
                .get("VM_FRONT_WING")
                .filter(|p| p.adjustable())
                .map_or(0.5, SetupParam::fraction),
            diff_preload: self.fraction("VM_DIFF_PRELOAD").unwrap_or(0.5),
            diff_preload_nm,
            diff_power: self.fraction("VM_DIFF_POWER").unwrap_or(0.5),
            diff_coast: self.fraction("VM_DIFF_COAST").unwrap_or(0.5),
            // LMU's index runs rearward (a higher index is less front bias).
            brake_bias: self.fraction("VM_BRAKE_BALANCE").map_or(0.5, |f| 1.0 - f),
            brake_bias_front,
            // Higher index = more toe-in (+) on both axles.
            toe: Axle::new(
                self.fraction("VM_FRONT_TOEIN").unwrap_or(0.5),
                self.fraction("VM_REAR_TOEIN").unwrap_or(0.5),
            ),
            camber_deg: Axle::new(
                self.pair_camber_deg("WM_CAMBER-W_FL", "WM_CAMBER-W_FR"),
                self.pair_camber_deg("WM_CAMBER-W_RL", "WM_CAMBER-W_RR"),
            ),
            // Higher index = stiffer slow and fast damping on both axles.
            slow_bump: Axle::new(
                self.pair_fraction("WM_SLOWBUMP-W_FL", "WM_SLOWBUMP-W_FR").unwrap_or(0.5),
                self.pair_fraction("WM_SLOWBUMP-W_RL", "WM_SLOWBUMP-W_RR").unwrap_or(0.5),
            ),
            slow_rebound: Axle::new(
                self.pair_fraction("WM_SLOWREBOUND-W_FL", "WM_SLOWREBOUND-W_FR").unwrap_or(0.5),
                self.pair_fraction("WM_SLOWREBOUND-W_RL", "WM_SLOWREBOUND-W_RR").unwrap_or(0.5),
            ),
            fast_bump: Axle::new(
                self.pair_fraction("WM_FASTBUMP-W_FL", "WM_FASTBUMP-W_FR").unwrap_or(0.5),
                self.pair_fraction("WM_FASTBUMP-W_RL", "WM_FASTBUMP-W_RR").unwrap_or(0.5),
            ),
            // Higher index = more intervention on all three.
            tc: TcSetting {
                map: self.fraction("VM_TRACTIONCONTROLMAP").unwrap_or(0.5),
                cut: self.fraction("VM_TRACTIONCONTROLPOWERCUTMAP").unwrap_or(0.5),
                slip: self.fraction("VM_TRACTIONCONTROLSLIPANGLEMAP").unwrap_or(0.5),
            },
            packers_mm: Axle::new(
                self.pair_packer_mm("WM_PACKERS-W_FL", "WM_PACKERS-W_FR"),
                self.pair_packer_mm("WM_PACKERS-W_RL", "WM_PACKERS-W_RR"),
            ),
            is_awd,
        }
    }
}

fn parse_first_number(text: &str) -> Option<f64> {
    let t = text.trim();
    let start = t.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let rest = &t[start..];
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn text_is_detached(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    t.contains("detach") || t.contains("discon") || t == "off"
}

// Parses a front:rear brake balance label like "53.5:46.5" into front share [0.30, 0.75].
fn parse_brake_bias_front(text: &str) -> Option<f64> {
    let (front, _) = text.split_once(':')?;
    let pct = parse_first_number(front)?;
    (30.0..=75.0).contains(&pct).then_some(pct / 100.0)
}

// Parses a torque label like "60 Nm" into Nm.
fn parse_torque_nm(text: &str) -> Option<f64> {
    let t = text.trim();
    if !t.to_ascii_lowercase().contains("nm") {
        return None;
    }
    parse_first_number(t)
}

// Parses an angle label like "-3.2 deg" or "-2.5°" into degrees.
fn parse_angle_deg(text: &str) -> Option<f64> {
    let t = text.trim();
    let low = t.to_ascii_lowercase();
    if !(low.contains("deg") || t.contains('°')) {
        return None;
    }
    parse_first_number(t)
}

// Parses a length label like "1.0 cm" or "14 mm" into millimetres.
fn parse_length_mm(text: &str) -> Option<f64> {
    let t = text.trim();
    let start = t.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let rest = &t[start..];
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(rest.len());
    let num: f64 = rest[..end].parse().ok()?;
    let unit = rest[end..].trim().to_ascii_lowercase();
    if unit.starts_with("cm") {
        Some(num * 10.0)
    } else if unit.starts_with("mm") {
        Some(num)
    } else {
        None
    }
}

// Parses a spring-rate label like "150 N/mm", "1200lbf/in", or "2100 N/cm" into N/mm.
fn parse_spring_n_mm(text: &str) -> Option<f64> {
    let t = text.trim();
    let start = t.find(|c: char| c.is_ascii_digit())?;
    let rest = &t[start..];
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let num: f64 = rest[..end].parse().ok()?;
    let unit = rest[end..].trim().to_ascii_lowercase();
    if unit.starts_with("n/mm") {
        Some(num)
    } else if unit.starts_with("n/cm") {
        Some(num * 0.1)
    } else if unit.starts_with("lbf/in") || unit.starts_with("lb/in") {
        Some(num * 0.175_126_835)
    } else {
        None
    }
}

// FNV-1a 64 of `bytes` as 16 hex digits.
pub fn fnv1a64_hex(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x}")
}

fn default_half() -> f64 {
    0.5
}

fn default_axle_half() -> Axle<f64> {
    Axle::new(0.5, 0.5)
}

fn default_axle_zero() -> Axle<f64> {
    Axle::new(0.0, 0.0)
}

fn default_axle_none() -> Axle<Option<f64>> {
    Axle::new(None, None)
}

fn default_axle_false() -> Axle<bool> {
    Axle::new(false, false)
}

// All fields normalized to [0.0, 1.0] across each parameter's selectable range,
// plus physical mm / N/mm / deg / Nm quantities where the LMU garage label supplies units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MechanicalSetup {
    pub spring: Axle<f64>,
    #[serde(default = "default_axle_none")]
    pub spring_n_mm: Axle<Option<f64>>,
    // Adjustable third-spring fraction per axle; None when the car lacks one.
    #[serde(default = "default_axle_none")]
    pub third_spring: Axle<Option<f64>>,
    pub arb: Axle<f64>,
    // True when an anti-roll bar sits at its detached/disconnected setting.
    #[serde(default = "default_axle_false")]
    pub arb_detached: Axle<bool>,
    pub ride_height: Axle<f64>,
    #[serde(default = "default_axle_none")]
    pub ride_height_mm: Axle<Option<f64>>,
    pub wing: f64,
    #[serde(default = "default_half")]
    pub front_wing: f64,
    pub diff_preload: f64,
    #[serde(default)]
    pub diff_preload_nm: Option<f64>,
    pub diff_power: f64,
    pub diff_coast: f64,
    // Front brake share across the setting's range: 1.0 = most front bias.
    pub brake_bias: f64,
    // Physical front brake share (e.g. 0.535 from "53.5:46.5") when labelled.
    #[serde(default)]
    pub brake_bias_front: Option<f64>,
    // 0.0 = max toe-out, 1.0 = max toe-in.
    #[serde(default = "default_axle_half")]
    pub toe: Axle<f64>,
    // Static camber in degrees (negative = top inward) when labelled.
    #[serde(default = "default_axle_none")]
    pub camber_deg: Axle<Option<f64>>,
    // 0.0 = softest, 1.0 = stiffest.
    #[serde(default = "default_axle_half")]
    pub slow_bump: Axle<f64>,
    #[serde(default = "default_axle_half")]
    pub slow_rebound: Axle<f64>,
    #[serde(default = "default_axle_half")]
    pub fast_bump: Axle<f64>,
    #[serde(default)]
    pub tc: TcSetting,
    // Corner packer thickness in mm per axle (0.0 = no packers).
    #[serde(default = "default_axle_zero")]
    pub packers_mm: Axle<f64>,
    // Front-axle hybrid drive present (LMH AWD hypercars).
    #[serde(default)]
    pub is_awd: bool,
}

// Traction control map, power cut and slip-angle map; 0.0 = least intervention.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TcSetting {
    pub map: f64,
    pub cut: f64,
    pub slip: f64,
}

impl Default for TcSetting {
    fn default() -> Self {
        Self { map: 0.5, cut: 0.5, slip: 0.5 }
    }
}

impl MechanicalSetup {
    // Physical static rake (rear − front) in mm when both axle heights carry length labels.
    #[inline]
    pub fn rake_mm(&self) -> Option<f64> {
        Some(self.ride_height_mm.rear? - self.ride_height_mm.front?)
    }

    #[inline]
    pub fn to_array(&self) -> [f64; 23] {
        [
            self.spring.front,
            self.spring.rear,
            self.arb.front,
            self.arb.rear,
            self.ride_height.front,
            self.ride_height.rear,
            self.wing,
            self.front_wing,
            self.diff_preload,
            self.diff_power,
            self.diff_coast,
            self.brake_bias,
            self.toe.front,
            self.toe.rear,
            self.slow_bump.front,
            self.slow_bump.rear,
            self.slow_rebound.front,
            self.slow_rebound.rear,
            self.tc.map,
            self.tc.cut,
            self.tc.slip,
            self.packers_mm.front / 50.0,
            self.packers_mm.rear / 50.0,
        ]
    }

    // Largest normalised difference over all mechanical coordinates.
    pub fn max_abs_diff(&self, other: &Self) -> f64 {
        self.to_array()
            .iter()
            .zip(other.to_array())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max)
    }
}

impl Default for MechanicalSetup {
    fn default() -> Self {
        Self {
            spring: Axle::new(0.5, 0.5),
            spring_n_mm: Axle::new(None, None),
            third_spring: Axle::new(None, None),
            arb: Axle::new(0.5, 0.5),
            arb_detached: Axle::new(false, false),
            ride_height: Axle::new(0.5, 0.5),
            ride_height_mm: Axle::new(None, None),
            wing: 0.5,
            front_wing: 0.5,
            diff_preload: 0.5,
            diff_preload_nm: None,
            diff_power: 0.5,
            diff_coast: 0.5,
            brake_bias: 0.5,
            brake_bias_front: None,
            toe: Axle::new(0.5, 0.5),
            camber_deg: Axle::new(None, None),
            slow_bump: Axle::new(0.5, 0.5),
            slow_rebound: Axle::new(0.5, 0.5),
            fast_bump: Axle::new(0.5, 0.5),
            tc: TcSetting::default(),
            packers_mm: Axle::new(0.0, 0.0),
            is_awd: false,
        }
    }
}

fn parse_param(val: &serde_json::Value) -> Option<SetupParam> {
    let obj = val.as_object()?;
    let value = obj.get("value").and_then(|v| v.as_i64())? as i32;
    let min = obj
        .get("minValue")
        .or_else(|| obj.get("min"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let max_exclusive = obj
        .get("maxValue")
        .or_else(|| obj.get("max"))
        .and_then(|v| v.as_i64())
        .unwrap_or(i64::from(value) + 1) as i32;
    let available = obj
        .get("available")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let text = obj
        .get("stringValue")
        .or_else(|| obj.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    Some(SetupParam {
        value,
        min,
        max_exclusive,
        available,
        text,
    })
}
