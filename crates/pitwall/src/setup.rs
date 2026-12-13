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

    pub fn mechanical_vector(&self) -> MechanicalSetup {
        MechanicalSetup {
            spring: Axle::new(
                self.pair_fraction("WM_SPRING-W_FL", "WM_SPRING-W_FR")
                    .unwrap_or(0.5),
                self.pair_fraction("WM_SPRING-W_RL", "WM_SPRING-W_RR")
                    .unwrap_or(0.5),
            ),
            arb: Axle::new(
                self.fraction("VM_FRONT_ANTISWAY").unwrap_or(0.5),
                self.fraction("VM_REAR_ANTISWAY").unwrap_or(0.5),
            ),
            ride_height: Axle::new(
                self.pair_fraction("WM_RIDEHEIGHT-W_FL", "WM_RIDEHEIGHT-W_FR")
                    .unwrap_or(0.5),
                self.pair_fraction("WM_RIDEHEIGHT-W_RL", "WM_RIDEHEIGHT-W_RR")
                    .unwrap_or(0.5),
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
            diff_power: self.fraction("VM_DIFF_POWER").unwrap_or(0.5),
            diff_coast: self.fraction("VM_DIFF_COAST").unwrap_or(0.5),
            // LMU's index runs rearward (a higher index is less front bias).
            brake_bias: self.fraction("VM_BRAKE_BALANCE").map_or(0.5, |f| 1.0 - f),
            // Higher index = more toe-in (+) on both axles.
            toe: Axle::new(
                self.fraction("VM_FRONT_TOEIN").unwrap_or(0.5),
                self.fraction("VM_REAR_TOEIN").unwrap_or(0.5),
            ),
            // Higher index = stiffer slow damping on both axles.
            slow_bump: Axle::new(
                self.pair_fraction("WM_SLOWBUMP-W_FL", "WM_SLOWBUMP-W_FR").unwrap_or(0.5),
                self.pair_fraction("WM_SLOWBUMP-W_RL", "WM_SLOWBUMP-W_RR").unwrap_or(0.5),
            ),
            slow_rebound: Axle::new(
                self.pair_fraction("WM_SLOWREBOUND-W_FL", "WM_SLOWREBOUND-W_FR").unwrap_or(0.5),
                self.pair_fraction("WM_SLOWREBOUND-W_RL", "WM_SLOWREBOUND-W_RR").unwrap_or(0.5),
            ),
            // Higher index = more intervention on all three.
            tc: TcSetting {
                map: self.fraction("VM_TRACTIONCONTROLMAP").unwrap_or(0.5),
                cut: self.fraction("VM_TRACTIONCONTROLPOWERCUTMAP").unwrap_or(0.5),
                slip: self.fraction("VM_TRACTIONCONTROLSLIPANGLEMAP").unwrap_or(0.5),
            },
        }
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

// All fields normalized to [0.0, 1.0] across each parameter's selectable range.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MechanicalSetup {
    pub spring: Axle<f64>,
    pub arb: Axle<f64>,
    pub ride_height: Axle<f64>,
    pub wing: f64,
    #[serde(default = "default_half")]
    pub front_wing: f64,
    pub diff_preload: f64,
    pub diff_power: f64,
    pub diff_coast: f64,
    // Front brake share across the setting's range: 1.0 = most front bias.
    pub brake_bias: f64,
    // 0.0 = max toe-out, 1.0 = max toe-in.
    #[serde(default = "default_axle_half")]
    pub toe: Axle<f64>,
    // 0.0 = softest, 1.0 = stiffest.
    #[serde(default = "default_axle_half")]
    pub slow_bump: Axle<f64>,
    #[serde(default = "default_axle_half")]
    pub slow_rebound: Axle<f64>,
    #[serde(default)]
    pub tc: TcSetting,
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
    #[inline]
    pub fn to_array(&self) -> [f64; 21] {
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
            arb: Axle::new(0.5, 0.5),
            ride_height: Axle::new(0.5, 0.5),
            wing: 0.5,
            front_wing: 0.5,
            diff_preload: 0.5,
            diff_power: 0.5,
            diff_coast: 0.5,
            brake_bias: 0.5,
            toe: Axle::new(0.5, 0.5),
            slow_bump: Axle::new(0.5, 0.5),
            slow_rebound: Axle::new(0.5, 0.5),
            tc: TcSetting::default(),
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
