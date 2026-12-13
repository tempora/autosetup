/* Which LMU vehicle each livery is.  A recording names only its livery
   (CarName, "TF Sport 2026 #2:LM"); LMU's local REST API lists every installed
   livery at CAR_LIST with displayProperties.displayName equal to that CarName,
   vehFile under Installed\Vehicles\<folder>\<version>\ and fullPathTree
   "<series>, <class>, <model name>".  The folder ("Corvette_Z06GT3R_2023") is
   the vehicle key of cars.toml.  */

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CAR_LIST: &str = "/rest/race/car";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Vehicle {
    pub folder: String,
    // "Chevrolet Corvette Z06 LMGT3.R".
    pub name: String,
    // As recordings name it: "GT3", "LMP2_ELMS", "Hyper".
    pub class: String,
}

// Livery → vehicle of every entry in a CAR_LIST reply; entries lacking a name or file are skipped.
pub fn parse_car_list(list: &Value) -> HashMap<String, Vehicle> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let livery = c.pointer("/displayProperties/displayName")?.as_str().filter(|n| !n.is_empty())?;
            let folder = vehicle_folder(c.get("vehFile")?.as_str()?)?;
            let tree: Vec<&str> = c.get("fullPathTree").and_then(Value::as_str).unwrap_or("").split(", ").collect();
            let name = tree.last().filter(|n| !n.is_empty()).map_or_else(|| folder.replace('_', " "), |n| (*n).to_string());
            let class = tree.get(1).map_or("", |c| if *c == "Hypercar" { "Hyper" } else { c }).to_string();
            Some((livery.to_string(), Vehicle { folder, name, class }))
        })
        .collect()
}

// `…\Installed\Vehicles\<folder>\<version>\<file>.VEH` → folder.
fn vehicle_folder(veh_file: &str) -> Option<String> {
    let mut parts = veh_file.split(['\\', '/']);
    parts.by_ref().find(|p| p.eq_ignore_ascii_case("Vehicles"))?;
    parts.next().filter(|f| !f.is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::{parse_car_list, Vehicle};

    // Entries as LMU 1.3 returns them (trimmed), plus one without a vehicle file.
    #[test]
    fn maps_each_livery_to_its_vehicle() {
        let reply = serde_json::json!([
            {"displayProperties": {"displayName": "TF Sport 2026 #2:LM"},
             "fullPathTree": "WEC 2026, GT3, Chevrolet Corvette Z06 LMGT3.R",
             "vehFile": "G:\\SteamLibrary\\steamapps\\common\\Le Mans Ultimate\\Installed\\Vehicles\\Corvette_Z06GT3R_2023\\1.27\\2_26_TFSPO46601482.VEH"},
            {"displayProperties": {"displayName": "DKR Engineering #4:ELMS25"},
             "fullPathTree": "ELMS 2025, LMP3, Ginetta G61-LT-P325 Evo",
             "vehFile": "D:\\LMU\\Installed\\Vehicles\\Ginetta_G61Evo_2025\\1.11\\4_25_DKR_E8E7FBE8C.VEH"},
            {"displayProperties": {"displayName": "DKR Engineering #4:ELMS26"},
             "fullPathTree": "ELMS 2026, LMP3, Ligier JS P325",
             "vehFile": "D:\\LMU\\Installed\\Vehicles\\Ligier_JSP325_2025\\1.13\\4_26_DKR_E89369431.VEH"},
            {"displayProperties": {"displayName": "No File #1:LM"}}
        ]);
        let map = parse_car_list(&reply);
        assert_eq!(map.len(), 3);
        let v = |f: &str, n: &str, c: &str| Vehicle { folder: f.into(), name: n.into(), class: c.into() };
        assert_eq!(map["TF Sport 2026 #2:LM"], v("Corvette_Z06GT3R_2023", "Chevrolet Corvette Z06 LMGT3.R", "GT3"));
        // Same team and number, another season: another car.
        assert_eq!(map["DKR Engineering #4:ELMS25"].folder, "Ginetta_G61Evo_2025");
        assert_eq!(map["DKR Engineering #4:ELMS26"].folder, "Ligier_JSP325_2025");
    }
}
