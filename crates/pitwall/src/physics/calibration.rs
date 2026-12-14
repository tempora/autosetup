/* Shipped per-class calibration, generated from real holdout pairs by the
   ignored `real_holdout_pairs_calibrate_and_prune_terms` test with
   PITWALL_WRITE_CALIBRATION set, and compiled in from calibration.json.
   A class without a calibration runs its baseline parameters and is marked
   unverified.  */

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::chassis::CarClass;
use crate::physics::calibrate::{ClassCalibration, Verification};
use crate::physics::{QssModel, Terms, VehicleParams};

pub const CALIBRATION_FILE: &str = "calibration.json";
const SHIPPED: &str = include_str!("../../calibration.json");

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CalibrationSet {
    pub classes: BTreeMap<CarClass, ClassCalibration>,
    // Per-car-model overrides keyed by CarSetup::signature().
    #[serde(default)]
    pub cars: BTreeMap<String, ClassCalibration>,
}

impl CalibrationSet {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("calibration serialises")
    }

    pub fn shipped() -> &'static Self {
        static SET: OnceLock<CalibrationSet> = OnceLock::new();
        SET.get_or_init(|| serde_json::from_str(SHIPPED).expect("calibration.json parses"))
    }

    fn build(class: CarClass, cal: Option<&ClassCalibration>) -> (QssModel, Verification) {
        match cal {
            Some(c) => {
                // Keep core chassis balance levers active while respecting
                // holdout-calibrated class-specific extensions (mech_rake,
                // heave_pitch, packers, fast_bump, tc) and gentle gain floors.
                let mut params = c.params;
                params.understeer_gain_deg = params.understeer_gain_deg.max(1.5);
                params.diff_gain_deg = params.diff_gain_deg.max(0.25);
                let terms = Terms {
                    load_sensitivity: true,
                    aero_balance: true,
                    diff: true,
                    longitudinal_transfer: true,
                    friction_circle: true,
                    damper_pitch: true,
                    ..c.terms
                };
                (QssModel::with_terms(params, terms), c.verification())
            }
            None => (QssModel::with_terms(VehicleParams::for_class(class), Terms::ALL), Verification::default()),
        }
    }

    pub fn model_for(&self, class: CarClass) -> (QssModel, Verification) {
        Self::build(class, self.classes.get(&class))
    }

    pub fn model_for_car(&self, class: CarClass, signature: &str) -> (QssModel, Verification) {
        Self::build(class, self.cars.get(signature).or_else(|| self.classes.get(&class)))
    }
}

pub fn model_for(class: CarClass) -> (QssModel, Verification) {
    CalibrationSet::shipped().model_for(class)
}

pub fn model_for_car(class: CarClass, signature: &str) -> (QssModel, Verification) {
    CalibrationSet::shipped().model_for_car(class, signature)
}
