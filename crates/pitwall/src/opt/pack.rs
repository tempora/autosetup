/* Trims exported from a settled stint (docs/setup-pack-design.md §4), each
   on top of the stint's setup as driven, within locks and setting ranges:
     Quali  fuel for QUALI_LAPS laps, brake ducts QUALI_DUCT_CLICKS more closed
     Race   brake ducts fully open
     Safe   the solver's moves toward one class feel step more understeer in
            every corner phase than the stint measured (Store::plan_safe)
   Fuel: VM_FUEL_LEVEL is a fuel ratio on virtual-energy cars (fuel = VE % ×
   ratio, VM_FUEL_CAPACITY labels the load "86.0L (25.5 laps)") and litres
   elsewhere ("75.0L (33.3 laps)"); either way the load scales with the value,
   so the Quali value is the current one × QUALI_LAPS / its lap estimate.
   Brake ducts: a higher index is more closed.  */

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::lmu::scales::{label_number, CarScales};
use crate::opt::Proposal;
use crate::setup::CarSetup;

pub const QUALI_LAPS: f64 = 5.5;
pub const QUALI_DUCT_CLICKS: i32 = 2;
const DUCTS: [&str; 2] = ["VM_BRAKE_DUCTS", "VM_BRAKE_DUCTS_REAR"];
const FUEL: &str = "VM_FUEL_LEVEL";
// Lap estimates of the load: on the capacity label with virtual energy, else on the fuel label.
const FUEL_LAPS: [&str; 2] = ["VM_FUEL_CAPACITY", FUEL];
// Fuel value per click when the car's scale has seen one setting only: LMU's
// ratio step (every car recorded) and litres.
const RATIO_STEP: f64 = 0.01;
const LITRE_STEP: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trim {
    Quali,
    Race,
    Safe,
}

impl Trim {
    pub const ALL: [Self; 3] = [Self::Quali, Self::Race, Self::Safe];

    // The {variant} name token.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quali => "Quali",
            Self::Race => "Race",
            Self::Safe => "Safe",
        }
    }
}

/* The trim's setup from the stint's `base`.  `safe`: the plan from
   Store::plan_safe; only its solver moves are taken.  */
pub fn trim_setup(trim: Trim, base: &CarSetup, scales: &CarScales, locks: &BTreeSet<String>, safe: Option<&Proposal>) -> CarSetup {
    let mut out = base.clone();
    let free = |key: &str| base.params.get(key).is_some_and(|p| p.adjustable()) && !locks.contains(key);
    match trim {
        Trim::Quali => {
            if let Some(v) = quali_fuel(base, scales).filter(|_| free(FUEL)) {
                out.set_value(FUEL, v);
            }
            for key in DUCTS.into_iter().filter(|k| free(k)) {
                out.set_value(key, base.params[key].value + QUALI_DUCT_CLICKS);
            }
        }
        Trim::Race => {
            for key in DUCTS.into_iter().filter(|k| free(k)) {
                out.set_value(key, base.params[key].min);
            }
        }
        Trim::Safe => {
            for c in safe.into_iter().flat_map(|p| &p.solution.changes) {
                for key in c.kind.keys() {
                    out.set_value(key, c.to);
                }
            }
        }
    }
    out
}

// Fuel setting index for QUALI_LAPS laps; None without a lap estimate.
fn quali_fuel(base: &CarSetup, scales: &CarScales) -> Option<i32> {
    let p = base.params.get(FUEL)?;
    let v0 = label_number(&p.text)?;
    let laps = FUEL_LAPS.iter().filter_map(|k| base.params.get(*k)).find_map(|q| laps_of(&q.text))?;
    let step = scales.get(FUEL).and_then(|s| s.per_step()).unwrap_or(if v0 < 5.0 { RATIO_STEP } else { LITRE_STEP });
    let target = v0 * QUALI_LAPS / laps;
    Some(p.value + ((target - v0) / step).round() as i32)
}

// "86.0L (25.5 laps)" → 25.5; None for "(0.0 laps)" or no estimate.
fn laps_of(label: &str) -> Option<f64> {
    let open = label.find('(')?;
    let inner = &label[open + 1..];
    inner.contains("lap").then(|| label_number(inner)).flatten().filter(|&l| l > 0.0)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{trim_setup, Trim};
    use crate::lmu::scales::CarScales;
    use crate::setup::CarSetup;

    fn param(min: i32, max: i32, value: i32, text: &str) -> String {
        format!(r#"{{"available": true, "minValue": {min}, "maxValue": {max}, "value": {value}, "stringValue": "{text}"}}"#)
    }

    // Settings as LMU records them on a virtual-energy GT3 (Porsche 911 GT3 R, Watkins Glen) and an LMP2.
    fn gt3() -> CarSetup {
        CarSetup::from_lmu_json(&format!(
            r#"{{"VM_FUEL_LEVEL": {}, "VM_FUEL_CAPACITY": {}, "VM_VIRTUAL_ENERGY": {}, "VM_BRAKE_DUCTS": {}, "VM_BRAKE_DUCTS_REAR": {}}}"#,
            param(0, 117, 97, "0.98"),
            param(0, 1, 0, "98.0L (31.9 laps)"),
            param(0, 101, 100, "100% (31.7 laps)"),
            param(0, 7, 2, "2"),
            param(0, 7, 6, "6"),
        ))
        .unwrap()
    }

    fn lmp2() -> CarSetup {
        CarSetup::from_lmu_json(&format!(
            r#"{{"VM_FUEL_LEVEL": {}, "VM_BRAKE_DUCTS": {}}}"#,
            param(0, 96, 70, "75.0L (33.3 laps)"),
            param(0, 4, 1, "1"),
        ))
        .unwrap()
    }

    fn value(s: &CarSetup, key: &str) -> i32 {
        s.params[key].value
    }

    /* Quali on the GT3 lowers the ratio, not the virtual energy, to 0.98 ×
       5.5 / 31.9 = 0.17 (index 16) and closes both ducts two clicks within
       range; on the LMP2 the litres go to 75 × 5.5 / 33.3 = 12.4 L.  */
    #[test]
    fn quali_fuels_for_five_and_a_half_laps_and_closes_the_ducts() {
        let none = BTreeSet::new();
        let q = trim_setup(Trim::Quali, &gt3(), &CarScales::default(), &none, None);
        assert_eq!((value(&q, "VM_FUEL_LEVEL"), value(&q, "VM_VIRTUAL_ENERGY")), (16, 100));
        assert_eq!((value(&q, "VM_BRAKE_DUCTS"), value(&q, "VM_BRAKE_DUCTS_REAR")), (4, 6));
        let p = trim_setup(Trim::Quali, &lmp2(), &CarScales::default(), &none, None);
        assert_eq!((value(&p, "VM_FUEL_LEVEL"), value(&p, "VM_BRAKE_DUCTS")), (7, 3));
    }

    #[test]
    fn race_opens_the_ducts_fully_and_locks_hold() {
        let r = trim_setup(Trim::Race, &gt3(), &CarScales::default(), &BTreeSet::new(), None);
        assert_eq!((value(&r, "VM_BRAKE_DUCTS"), value(&r, "VM_BRAKE_DUCTS_REAR"), value(&r, "VM_FUEL_LEVEL")), (0, 0, 97));
        let locked = BTreeSet::from(["VM_BRAKE_DUCTS_REAR".to_string(), "VM_FUEL_LEVEL".to_string()]);
        let q = trim_setup(Trim::Quali, &gt3(), &CarScales::default(), &locked, None);
        assert_eq!((value(&q, "VM_BRAKE_DUCTS"), value(&q, "VM_BRAKE_DUCTS_REAR"), value(&q, "VM_FUEL_LEVEL")), (4, 6, 97));
    }
}
