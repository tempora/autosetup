//! Every API route the UI calls, against a throwaway LMU folder: copies of
//! the latest stints of one car and layout from PITWALL_TELEMETRY_DIR and of
//! the saved setups beside it. Writing a setup lands in the copy, never in
//! the install.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pitwall::lmu::paths::LmuPaths;
use serde_json::{json, Value};

use crate::api::call;
use crate::app::App;

const STINTS: usize = 4;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

// Saves every GET reply to PITWALL_DUMP_DIR (when set), named by the path with
// anything but letters and digits as '_', for replaying the UI without the app.
fn get(app: &Arc<App>, path: &str) -> Value {
    let v = call(app, path, None).unwrap_or_else(|e| panic!("GET {path}: {e}"));
    if let Some(dir) = std::env::var_os("PITWALL_DUMP_DIR") {
        let name: String = path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(PathBuf::from(dir).join(format!("{name}.json")), v.to_string()).unwrap();
    }
    v
}

fn post(app: &Arc<App>, path: &str, body: Value) -> Value {
    call(app, path, Some(body.clone())).unwrap_or_else(|e| panic!("POST {path} {body}: {e}"))
}

// A description can be cleared; a cleared file name falls back to the default.
#[test]
fn empty_description_is_kept_and_empty_name_is_not() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join(format!("templates_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let app = Arc::new(App::open(root.join("pitwall.duckdb"), None, None).unwrap());
    post(&app, "/api/settings", json!({"templates": {"name": "{track} {n}", "final": "{track} {variant} b{build}", "notes": "from {stint}"},
                                        "cleanup_working": false, "single_working_slot": true}));
    let saved = get(&app, "/api/settings");
    assert_eq!(saved["templates"]["final"], "{track} {variant} b{build}");
    assert_eq!(saved["cleanup_working"], false);
    assert_eq!(saved["single_working_slot"], true);
    let s = post(&app, "/api/settings", json!({"templates": {"name": "  ", "final": "  ", "notes": ""}}));
    assert_eq!(s["templates"]["notes"], "");
    assert!(s["templates"]["name"].is_null());
    assert!(s["templates"]["final"].is_null());
    assert_eq!(get(&app, "/api/settings")["templates"]["notes"], "");
    drop(app);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "requires local LMU recordings and saved setups (PITWALL_TELEMETRY_DIR)"]
fn every_route_answers_on_real_recordings() {
    let tel = PathBuf::from(std::env::var("PITWALL_TELEMETRY_DIR").expect("PITWALL_TELEMETRY_DIR"));
    let root = std::env::temp_dir().join(format!("autosetup_desktop_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = LmuPaths { root: root.clone() };
    copy_dir(&tel.parent().unwrap().join("player").join("Settings"), &paths.settings());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&tel)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "duckdb") && p.file_name().unwrap().to_string_lossy().starts_with("Circuit de Barcelona"))
        .collect();
    files.sort();
    std::fs::create_dir_all(paths.telemetry()).unwrap();
    for f in files.iter().rev().take(STINTS) {
        std::fs::copy(f, paths.telemetry().join(f.file_name().unwrap())).unwrap();
    }
    let app = Arc::new(App::open(root.join("pitwall.duckdb"), Some(paths.clone()), None).unwrap());

    assert!(post(&app, "/api/import", json!({}))["imported"].as_u64().unwrap() > 0);
    let sessions = get(&app, "/api/sessions")["sessions"].as_array().unwrap().clone();
    let session = sessions.iter().find(|s| s["laps"].as_u64().unwrap() > 0).expect("a session with laps");
    let stints = get(&app, &format!("/api/stints?session={}", session["id"]))["stints"].as_array().unwrap().clone();
    let stint = stints.iter().rev().find(|s| s["laps"].as_array().unwrap().iter().any(|l| l["clean"] == true)).expect("a clean lap");
    let (id, file) = (stint["id"].as_i64().unwrap(), stint["file_name"].as_str().unwrap().to_string());
    let seq = stint["laps"].as_array().unwrap().iter().find(|l| l["clean"] == true).unwrap()["seq"].as_u64().unwrap();
    println!("{} stints in session {}; stint {id} lap {seq}", stints.len(), session["context"]);
    // The stint numbers panel reads these per-lap means: present and physical on a real Barcelona recording.
    let stats = &stint["stats"];
    assert!(stats["flying_laps"].as_u64().unwrap() > 0);
    let vmax_kmh = stats["v_max_ms"].as_f64().unwrap() * 3.6;
    assert!((200.0..300.0).contains(&vmax_kmh), "top speed {vmax_kmh} km/h");
    for w in ["fl", "fr", "rl", "rr"] {
        assert!(stats["t_crown"][w].as_f64().unwrap().abs() < 30.0);
        assert!((0.0..120.0).contains(&stats["rh_min_mm"][w].as_f64().unwrap()));
    }

    let map = get(&app, &format!("/api/trackmap?context={}", session["context"].as_str().unwrap()));
    for s in &stints {
        let sid = s["id"].as_i64().unwrap();
        get(&app, &format!("/api/proposal?stint={sid}"));
        get(&app, &format!("/api/histograms?stint={sid}&kerbs=off&bin=10"));
        for l in s["laps"].as_array().unwrap().iter().filter(|l| l["complete"] == true && l["in_pits"] == false) {
            get(&app, &format!("/api/lap?stint={sid}&seq={}", l["seq"]));
        }
    }
    assert!(map["map"]["points"].as_array().unwrap().len() > 100);
    let lap = get(&app, &format!("/api/lap?stint={id}&seq={seq}"));
    assert_eq!(lap["trace"]["distance"].as_array().unwrap().len(), lap["trace"]["x"].as_array().unwrap().len());
    let pr = get(&app, &format!("/api/proposal?stint={id}"));
    assert_eq!(pr["why"]["changes"].as_array().unwrap().len(), pr["changes"].as_array().unwrap().len());
    assert!(get(&app, &format!("/api/histograms?stint={id}&kerbs=off&bin=10"))["wheels"]["fl"]["counts"].is_array());
    for route in ["/api/state", "/api/live", "/api/welcome", "/api/driver", "/api/settings", "/api/about", "/api/health"] {
        get(&app, route);
    }

    let r = post(&app, "/api/rating", json!({"file_name": file, "kerbs_unstable": true}));
    assert_eq!(r["rating"]["kerbs_unstable"], true);
    let t = post(&app, "/api/feedback", json!({"stint": id, "axis": "front", "value": -0.25}));
    assert!((t["target"]["front"].as_f64().unwrap() + 0.25).abs() < 1e-9);
    assert_eq!(post(&app, "/api/lock", json!({"stint": id}))["target"]["anchor"], "fingerprint");
    let key = get(&app, "/api/settings")["fingerprints"][0]["car_key"].clone();
    assert_eq!(post(&app, "/api/forget", json!({"car_key": key}))["forgotten"], true);
    let s = post(&app, "/api/settings", json!({"units": {"speed": "mph"}, "templates": {"name": "{track} test {n}"}}));
    assert_eq!(s["units"]["speed"], "mph");

    let pr = get(&app, &format!("/api/proposal?stint={id}"));
    if let Some(c) = pr["changes"].as_array().unwrap().first() {
        let keys = c["keys"].clone();
        let locked = post(&app, "/api/locks", json!({"stint": id, "keys": keys, "locked": true}));
        assert_eq!(locked["locks"].as_array().unwrap().len(), keys.as_array().unwrap().len());
        assert!(call(&app, "/api/write", Some(json!({"stint": id, "signature": pr["signature"]}))).is_err(), "wrote a stale proposal");
        post(&app, "/api/locks", json!({"stint": id, "keys": keys, "locked": false}));
        let preview = pr["target"]["file"].as_str().expect("a file-name preview, which the Write button needs").to_string();
        assert!(pr["error"].is_null(), "{}", pr["error"]);
        let w = post(&app, "/api/write", json!({"stint": id, "signature": pr["signature"]}));
        assert_eq!(w["file"], preview.as_str(), "written under another name than previewed");
        let written = PathBuf::from(w["path"].as_str().unwrap());
        println!("wrote {}", written.display());
        assert!(written.starts_with(paths.settings()) && written.is_file(), "{}", written.display());
        assert!(written.file_name().unwrap().to_string_lossy().contains(" test "));
        // Recorded as a working setup whose bytes on disk are still the ones written.
        let working = get(&app, "/api/working-setups")["working"].as_array().unwrap().clone();
        assert!(working.iter().any(|c| c["file"] == w["file"] && c["modified"] == false), "{working:?}");
        assert_eq!(get(&app, "/api/settings")["working_count"], working.len());

        // Single working slot overwrites the untouched working file in place, and falls back to a new file if edited in garage.
        post(&app, "/api/settings", json!({"single_working_slot": true}));
        let w2 = post(&app, "/api/write", json!({"stint": id, "signature": pr["signature"]}));
        assert_eq!(w2["file"], w["file"], "single_working_slot did not reuse the untouched slot");
        assert_eq!(get(&app, "/api/working-setups")["working"].as_array().unwrap().len(), 1);
        let edited_bytes = format!("{}// garage tweak\r\n", std::fs::read_to_string(&written).unwrap());
        std::fs::write(&written, edited_bytes).unwrap();
        let w3 = post(&app, "/api/write", json!({"stint": id, "signature": pr["signature"]}));
        assert_ne!(w3["file"], w["file"], "single_working_slot clobbered a garage-edited file");
        post(&app, "/api/settings", json!({"single_working_slot": false}));

        // Working cleanup skips the garage-edited file unless forced, and deletes the untouched one.
        let ws = get(&app, "/api/working-setups")["working"].as_array().unwrap().clone();
        let edited_id = ws.iter().find(|c| c["modified"] == true).unwrap()["id"].as_i64().unwrap();
        let fresh_id = ws.iter().find(|c| c["modified"] == false).unwrap()["id"].as_i64().unwrap();
        let cln = post(&app, "/api/working-cleanup", json!({"prune": [edited_id, fresh_id]}));
        assert_eq!(cln["pruned"].as_array().unwrap().len(), 1);
        assert_eq!(cln["skipped"].as_array().unwrap().len(), 1);
        assert!(written.is_file(), "garage-edited working file was deleted without force");
        post(&app, "/api/working-cleanup", json!({"prune": [edited_id], "force": [edited_id]}));
        assert!(!written.exists());

        // Write one clean working setup again for Finalize to clean up alongside writing the pack.
        let w = post(&app, "/api/write", json!({"stint": id, "signature": pr["signature"]}));
        let written = PathBuf::from(w["path"].as_str().unwrap());

        // Finalize: three trims named after the final template, Safe carries a Why summary, working write offered for cleanup.
        let pk = get(&app, &format!("/api/pack?stint={id}"));
        let trims = pk["trims"].as_array().unwrap();
        assert_eq!(trims.iter().map(|t| t["label"].as_str().unwrap()).collect::<Vec<_>>(), ["Quali", "Race", "Safe"]);
        assert!(trims[2]["why"]["headline"].is_string(), "Safe trim missing Why summary: {}", trims[2]);
        for t in trims {
            assert!(t["file"].as_str().is_some_and(|f| f.contains(t["label"].as_str().unwrap())), "{t}");
            println!("{}: {}", t["label"], t["changes"].as_array().unwrap().iter().map(|c| format!("{} {}→{}", c["name"], c["before_text"], c["after_text"])).collect::<Vec<_>>().join(", "));
        }
        let ids: Vec<i64> = pk["working"].as_array().unwrap().iter().map(|w| w["id"].as_i64().unwrap()).collect();
        assert!(!ids.is_empty());
        let out = post(&app, "/api/pack-write", json!({"stint": id, "trims": ["quali", "race", "safe"], "prune": ids}));
        let finals: Vec<PathBuf> = out["written"].as_array().unwrap().iter().map(|f| written.parent().unwrap().join(f.as_str().unwrap())).collect();
        assert_eq!(finals.len(), 3);
        assert!(finals.iter().all(|f| f.is_file()) && !written.exists(), "{out}");
        assert!(app.store().prune_candidates(None).unwrap().is_empty());
    }
    assert!(call(&app, "/api/nothing", None).is_err());
    drop(app);
    let _ = std::fs::remove_dir_all(&root);
}

/* Reads the livery list from a running LMU: every livery maps to a vehicle
   folder that exists in the install.  */
#[test]
#[ignore = "requires LMU running (its REST API on 127.0.0.1:6397)"]
fn the_running_game_lists_each_livery_with_an_installed_vehicle() {
    let list = crate::live::car_list().expect("no livery list from LMU");
    let vehicles = pitwall::lmu::paths::find_install().unwrap().root.join("Installed").join("Vehicles");
    assert!(list.len() > 100, "only {} liveries", list.len());
    for (livery, vehicle) in &list {
        assert!(vehicles.join(&vehicle.folder).is_dir(), "{livery}: {} not installed", vehicle.folder);
    }
}
