/* Store and watcher tests.  Synthetic recordings are complete LMU files
   (metrics::tests fixture) in temporary folders; the ignored test imports
   real recordings from copies and drives the planner through the store.
   Nothing is written to the LMU install.  */

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ::duckdb::Connection;

use crate::lmu::vehicles::Vehicle;
use crate::metrics::analyse_stint;
use crate::metrics::tests::write_recording;
use crate::store::watch::{sync, Entry, Watcher, SETTLE_S};
use crate::store::Store;
use crate::telemetry::duckdb::{wal_of, DuckDbRecording};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("pitwall_store_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Telemetry")).unwrap();
        Self(d)
    }

    fn telemetry(&self) -> PathBuf {
        self.0.join("Telemetry")
    }

    fn store(&self) -> Store {
        Store::open(&self.0.join("store").join("pitwall.duckdb")).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// Every file in `dir` with its bytes.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()))
        .collect();
    v.sort();
    v
}

const NAME: &str = "Slalom_P_2026-11-13T16_58_22Z.duckdb";

#[test]
fn a_stored_stint_reads_back_exactly_after_reopening_and_lmus_folder_is_untouched() {
    let tmp = TempDir::new("roundtrip");
    let path = tmp.telemetry().join(NAME);
    write_recording(&path, 1.25);
    let before = snapshot(&tmp.telemetry());
    let first = tmp.store().import(&path).unwrap().id;
    assert_eq!(tmp.store().import(&path).unwrap().id, first, "re-importing changed the stint's id");
    let back = tmp.store().stint(NAME).unwrap().expect("stored");
    assert_eq!(back.id, first);
    let fresh = analyse_stint(&DuckDbRecording::open(&path).unwrap(), None).unwrap();
    assert_eq!(back.usable(), Some(&fresh), "metrics change through the store");
    assert_eq!((back.meta.track.as_str(), back.meta.car_name.as_str()), ("Slalom", "Fixture GT3 #1"));
    assert_eq!(snapshot(&tmp.telemetry()), before, "the telemetry folder changed");
}

#[test]
fn a_leftover_wal_is_replayed_from_a_copy_without_touching_lmus_files() {
    let tmp = TempDir::new("wal");
    let path = tmp.telemetry().join(NAME);
    write_recording(&path, 1.0);
    // The game stops mid-outing: the last write is only in the log.
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "pragma disable_checkpoint_on_shutdown;
         insert into metadata values ('RecordingTime', '2026-11-13T16_58_22Z');",
    )
    .unwrap();
    drop(conn);
    assert!(wal_of(&path).exists(), "fixture left no write-ahead log");
    let before = snapshot(&tmp.telemetry());

    let s = tmp.store().import(&path).unwrap();
    assert_eq!(s.meta.recorded_at, Some(1_794_589_102), "the log was not replayed");
    assert!(s.usable().is_some());
    assert_eq!(snapshot(&tmp.telemetry()), before, "LMU's recording or its log changed");
}

#[test]
fn stints_analysed_by_another_metrics_version_are_reanalysed_from_their_recording() {
    let tmp = TempDir::new("stale");
    let path = tmp.telemetry().join(NAME);
    write_recording(&path, 1.25);
    let store = tmp.store();
    let fresh = store.import(&path).unwrap();
    store.conn.execute("update recordings set metrics_version = metrics_version - 1, metrics = '{}'", []).unwrap();
    assert!(store.stint(NAME).is_err(), "an old metrics layout no longer parses");
    assert_eq!(store.stale().unwrap(), [NAME]);
    assert_eq!(store.refresh_stale(&tmp.telemetry()).unwrap(), [NAME]);
    assert!(store.stale().unwrap().is_empty());
    assert_eq!(store.stint(NAME).unwrap().unwrap().usable(), fresh.usable());
}

/* The fixture's livery becomes a Porsche 911 GT3 R (2.507 m, shorter than
   the 2.65 m GT3 figure): its stint turns stale, and re-analysed it subtracts
   less path curvature, so every cell reads more understeer.  */
#[test]
fn a_livery_learned_from_the_game_reanalyses_its_stints_with_the_vehicle_wheelbase() {
    let tmp = TempDir::new("livery");
    let path = tmp.telemetry().join(NAME);
    write_recording(&path, 1.25);
    let store = tmp.store();
    let class = store.import(&path).unwrap();
    assert_eq!(class.vehicle, None);
    assert!(store.stale().unwrap().is_empty());

    let v = |folder: &str, name: &str, class: &str| Vehicle { folder: folder.into(), name: name.into(), class: class.into() };
    let list = HashMap::from([
        ("Fixture GT3 #1:LM".to_string(), v("911GT3R_2024", "Porsche 911 GT3 R LMGT3", "GT3")),
        ("Other #2:LM".to_string(), v("Oreca_07_LM_2023", "Oreca 07", "LMP2")),
    ]);
    assert_eq!(store.note_liveries(&list).unwrap(), 2);
    assert_eq!(store.note_liveries(&list).unwrap(), 0, "an unchanged list changed liveries");
    assert_eq!(store.stale().unwrap(), [NAME]);
    assert_eq!(store.refresh_stale(&tmp.telemetry()).unwrap(), [NAME]);
    assert!(store.stale().unwrap().is_empty());

    let own = store.stint(NAME).unwrap().unwrap();
    assert_eq!(own.vehicle.as_deref(), Some("911GT3R_2024"));
    let (c, o) = (class.usable().unwrap(), own.usable().unwrap());
    assert_eq!((c.geometry.wheelbase.raw(), o.geometry.wheelbase.raw()), (2.65, 2.507));
    assert!(!o.cells.is_empty() && o.cells.len() == c.cells.len());
    for (a, b) in c.cells.iter().zip(&o.cells) {
        assert_eq!(a.cell, b.cell);
        assert!(b.ua.raw() > a.ua.raw(), "{:?}: {} → {}", a.cell, a.ua.raw(), b.ua.raw());
    }
}

fn entry(name: &str, size: u64, wal: bool) -> Entry {
    Entry { name: name.into(), size, wal }
}

#[test]
fn an_outing_is_ready_the_moment_its_log_goes_and_never_while_driving() {
    let mut w = Watcher::default();
    let stored = HashMap::new();
    for t in 0..10 {
        let size = 1000 + 100 * t;
        assert!(w.poll(&[entry("a", size, true)], &stored, true, f64::from(t as u32)).is_empty(), "ready while driving");
    }
    assert_eq!(w.poll(&[entry("a", 2000, false)], &stored, true, 10.0), ["a"], "log gone: finished at once");
}

#[test]
fn new_files_wait_for_their_size_to_hold_and_stored_ones_are_skipped() {
    let mut w = Watcher::default();
    let mut stored = HashMap::new();
    assert!(w.poll(&[entry("b", 500, false)], &stored, false, 0.0).is_empty());
    assert!(w.poll(&[entry("b", 800, false)], &stored, false, 2.0).is_empty(), "still growing");
    assert!(w.poll(&[entry("b", 800, false)], &stored, false, 2.0 + SETTLE_S - 0.1).is_empty());
    assert_eq!(w.poll(&[entry("b", 800, false)], &stored, false, 2.0 + SETTLE_S), ["b"]);
    assert_eq!(w.poll(&[entry("b", 800, false)], &stored, false, 9.0), ["b"], "not stored yet (LMU held it): still ready");
    stored.insert("b".to_string(), 800);
    assert!(w.poll(&[entry("b", 800, false)], &stored, false, 10.0).is_empty());
    assert!(w.poll(&[entry("b", 900, false)], &stored, false, 11.0).is_empty(), "grew: wait again");
    assert_eq!(w.poll(&[entry("b", 900, false)], &stored, false, 11.0 + SETTLE_S), ["b"]);
}

#[test]
fn sync_imports_each_finished_recording_once_and_keeps_unusable_ones_with_their_reason() {
    let tmp = TempDir::new("sync");
    let dir = tmp.telemetry();
    write_recording(&dir.join(NAME), 1.0);
    std::fs::write(dir.join("Broken_P_2026-11-13T17_00_00Z.duckdb"), b"not a database").unwrap();
    let driving = dir.join("Slalom_P_2026-11-13T17_30_00Z.duckdb");
    write_recording(&driving, 1.1);
    std::fs::write(wal_of(&driving), b"").unwrap();
    let store = tmp.store();
    let mut w = Watcher::default();

    assert!(sync(&store, &mut w, &dir, true, 0.0).unwrap().imported.is_empty(), "nothing has held its size yet");
    let r = sync(&store, &mut w, &dir, true, SETTLE_S).unwrap();
    let mut got = r.imported.clone();
    got.sort();
    assert_eq!(got, ["Broken_P_2026-11-13T17_00_00Z.duckdb", NAME]);
    assert_eq!(r.driving, 1);
    let broken = store.stint("Broken_P_2026-11-13T17_00_00Z.duckdb").unwrap().unwrap();
    assert!(broken.metrics.as_ref().is_err_and(|e| !e.is_empty()), "{:?}", broken.metrics.err());
    assert!(sync(&store, &mut w, &dir, true, 2.0 * SETTLE_S).unwrap().imported.is_empty(), "imported twice");

    std::fs::remove_file(wal_of(&driving)).unwrap();
    let r = sync(&store, &mut w, &dir, true, 2.0 * SETTLE_S + 1.0).unwrap();
    assert_eq!(r.imported, ["Slalom_P_2026-11-13T17_30_00Z.duckdb"]);
    assert_eq!(store.usable_stints().unwrap().len(), 2);
}

#[cfg(test)]
mod local {
    use super::*;
    use crate::opt::rules::Rule;
    use crate::opt::solve::Toggles;
    use crate::opt::target::Anchor;
    use crate::opt::Proposal;
    use crate::store::Rating;
    use crate::telemetry::TelemetrySource;
    use crate::testdata::local_recordings;
    use std::collections::BTreeMap;

    const MAX_STINTS: usize = 6;

    // Every setting key a proposal moves.
    fn moved(p: &Proposal) -> Vec<String> {
        let main = p.solution.changes.iter().flat_map(|c| c.kind.keys().iter().map(|k| k.to_string()));
        let rules = p.rules.iter().flat_map(|r| r.keys.clone());
        let dampers = p.dampers.changes.iter().flat_map(|d| d.keys.clone());
        main.chain(rules).chain(dampers).collect()
    }

    /* Imports the latest stints of the busiest car and layout without ABS
       (LMU's files copied first, so the watcher sees a quiet folder), checks
       the stored metrics against a fresh analysis, then drives the planner
       through the store: a lock keeps its setting still, lock-ups bring brake
       pressure down, a locked fingerprint anchors the target, and a short
       stint steps back to the last good one without repeating its moves.  */
    #[test]
    #[ignore = "requires local LMU recordings (PITWALL_TELEMETRY_DIR)"]
    fn real_store_drives_the_planner() {
        let mut groups: BTreeMap<(String, String), Vec<(PathBuf, bool)>> = BTreeMap::new();
        for path in local_recordings() {
            let Ok(meta) = DuckDbRecording::open(&path).and_then(|r| r.metadata()) else { continue };
            let abs = meta.setup.params.get("VM_ANTILOCKBRAKESYSTEMMAP").is_some_and(|p| p.adjustable());
            let pressure = meta.setup.params.get("VM_BRAKE_PRESSURE").is_some_and(|p| p.adjustable());
            groups.entry((meta.setup.signature(), meta.layout)).or_default().push((path, pressure && !abs));
        }
        let ((sig, layout), mut files) = groups
            .into_iter()
            .filter(|(_, f)| f.iter().all(|(_, no_abs)| *no_abs))
            .max_by_key(|(_, f)| f.len())
            .expect("a car without ABS");
        files.sort();
        let files: Vec<PathBuf> = files.into_iter().rev().take(MAX_STINTS).map(|(p, _)| p).collect();

        let tmp = TempDir::new("real");
        for f in &files {
            std::fs::copy(f, tmp.telemetry().join(f.file_name().unwrap())).unwrap();
        }
        let store = tmp.store();
        let mut w = Watcher::default();
        sync(&store, &mut w, &tmp.telemetry(), false, 0.0).unwrap();
        let r = sync(&store, &mut w, &tmp.telemetry(), false, SETTLE_S).unwrap();
        assert_eq!(r.imported.len(), files.len());
        assert!(sync(&store, &mut w, &tmp.telemetry(), false, 2.0 * SETTLE_S).unwrap().imported.is_empty());

        for f in &files {
            let name = f.file_name().unwrap().to_string_lossy();
            let stored = store.stint(&name).unwrap().unwrap();
            let fresh = analyse_stint(&DuckDbRecording::open(f).unwrap(), None).ok();
            assert_eq!(stored.usable(), fresh.as_ref(), "{name}: stored metrics differ");
        }
        let stints = store.stints_of(&sig, &layout).unwrap();
        println!("{} @ {layout}: {} usable of {} stints", stints[0].meta.car_name, stints.len(), files.len());
        let flying = |s: &crate::store::StoredStint| s.usable().unwrap().laps.iter().any(|l| l.is_flying());
        let latest = stints.iter().rev().find(|s| flying(s)).expect("a stint with a flying lap");
        let plan = |name: &str| store.plan_for(name, Toggles::default()).unwrap().unwrap();

        let base = plan(&latest.file_name);
        let keys = moved(&base.proposal);
        println!("as driven: moves {keys:?}");
        assert!(!keys.is_empty(), "nothing proposed: no lock to test");
        let key = &keys[0];
        store.set_lock(&sig, &layout, key, true).unwrap();
        assert!(!moved(&plan(&latest.file_name).proposal).contains(key), "{key} moved while locked");
        store.set_lock(&sig, &layout, key, false).unwrap();
        assert_eq!(plan(&latest.file_name).proposal, base.proposal, "unlocking did not restore the proposal");

        store.set_rating(&latest.file_name, &Rating { lockups: true, ..Rating::default() }).unwrap();
        let lockups = plan(&latest.file_name).proposal;
        let bp = lockups.rules.iter().find(|r| r.rule == Rule::BrakePressure).expect("lock-ups moved no brake pressure");
        assert!(bp.to < bp.from, "lock-ups raised brake pressure");
        store.set_rating(&latest.file_name, &Rating::default()).unwrap();

        assert_eq!(base.proposal.target.anchor, Anchor::FastNeutral);
        store.lock_fingerprint(latest).unwrap();
        assert_eq!(plan(&latest.file_name).proposal.target.anchor, Anchor::Fingerprint);
        assert!(store.forget_fingerprint(&sig).unwrap());
        assert_eq!(plan(&latest.file_name).proposal, base.proposal, "forgetting the fingerprint did not restore the target");
    }

    /* A stint without a flying lap after a good one, from real recordings:
       unanswered, the proposal is built from the good stint and does not
       repeat the short stint's moves; called fine, the short stint is its own
       base.  */
    #[test]
    #[ignore = "requires local LMU recordings (PITWALL_TELEMETRY_DIR)"]
    fn real_short_stint_steps_back_to_the_last_good_one() {
        use crate::metrics::laps::segment_laps;

        let mut groups: BTreeMap<(String, String), Vec<(PathBuf, bool)>> = BTreeMap::new();
        for path in local_recordings() {
            let Ok(rec) = DuckDbRecording::open(&path) else { continue };
            let (Ok(meta), Ok(laps)) = (rec.metadata(), segment_laps(&rec)) else { continue };
            groups.entry((meta.setup.signature(), meta.layout)).or_default().push((path, laps.iter().any(|l| l.is_flying())));
        }
        let candidates: Vec<(PathBuf, PathBuf)> = groups
            .into_values()
            .flat_map(|mut g| {
                g.sort();
                (1..g.len())
                    .filter(|&i| !g[i].1)
                    .filter_map(|i| g[..i].iter().rev().find(|(_, f)| *f).map(|(good, _)| (good.clone(), g[i].0.clone())))
                    .collect::<Vec<_>>()
            })
            .collect();
        let tmp = TempDir::new("short");
        let store = tmp.store();
        let (good, short) = candidates
            .iter()
            .find_map(|(good, short)| {
                let copy = |f: &PathBuf| {
                    let to = tmp.telemetry().join(f.file_name().unwrap());
                    std::fs::copy(f, &to).unwrap();
                    store.import(&to).unwrap()
                };
                let (g, s) = (copy(good), copy(short));
                (g.usable().is_some() && s.usable().is_some()).then_some((g, s))
            })
            .expect("no usable short stint after a good one");
        let differ = good.meta.setup.params.iter().filter(|(k, q)| short.meta.setup.params.get(*k).is_some_and(|r| r.value != q.value)).count();
        println!("{} @ {}: short {} after {}, {differ} settings differ", short.meta.car_name, short.meta.layout, short.file_name, good.file_name);

        let p = store.plan_for(&short.file_name, Toggles::default()).unwrap().unwrap();
        assert_eq!(p.base.file_name, good.file_name, "not built from the last good stint");
        assert_eq!(p.undone.as_ref().map(|u| u.file_name.as_str()), Some(short.file_name.as_str()));
        for c in &p.proposal.solution.changes {
            let vals: Vec<f64> = c.kind.keys().iter().filter_map(|k| short.meta.setup.params.get(*k)).map(|q| f64::from(q.value)).collect();
            let step = (vals.iter().sum::<f64>() / vals.len().max(1) as f64).round() as i32 - c.from;
            assert!(step == 0 || (c.to - c.from) * step.signum() < step.abs(), "repeated the short stint's {:?}", c.kind);
        }
        println!("moves {:?}", moved(&p.proposal));
        store.set_rating(&short.file_name, &Rating { undrivable: Some(false), ..Rating::default() }).unwrap();
        let fine = store.plan_for(&short.file_name, Toggles::default()).unwrap().unwrap();
        assert_eq!((fine.base.file_name.as_str(), fine.undone.is_none()), (short.file_name.as_str(), true));
    }
}

/* Working-file cleanup in a Settings track folder holding a saved setup of
   the driver's, three working files (one edited after writing, one already
   deleted) and a final export: only the untouched working file is deleted,
   the edited one only when forced, and nothing else is ever listed.  */
#[test]
fn cleanup_deletes_only_untouched_working_setups() {
    use crate::lmu::writer::Written;
    use crate::setup::{fnv1a64_hex, CarSetup};
    use crate::store::SetupRole;
    let tmp = TempDir::new("prune");
    let path = tmp.telemetry().join(NAME);
    write_recording(&path, 1.25);
    let store = tmp.store();
    let stint = store.import(&path).unwrap();
    let track = tmp.0.join("Settings").join("Slalom");
    std::fs::create_dir_all(&track).unwrap();
    let own = track.join("my setup.svm");
    std::fs::write(&own, b"[GENERAL]\r\nNotes=\"mine\"\r\n").unwrap();
    let write = |name: &str, role: SetupRole, variant: Option<&str>| {
        let p = track.join(name);
        let bytes = format!("[GENERAL]\r\nNotes=\"{name}\"\r\n").into_bytes();
        std::fs::write(&p, &bytes).unwrap();
        let w = Written { path: p.clone(), template: Some(own.clone()), changes: Vec::new(), missing: Vec::new(), bytes_hash: fnv1a64_hex(&bytes) };
        (store.record_written(&stint, &w, &CarSetup::default(), role, variant).unwrap(), p)
    };
    let (untouched, p_untouched) = write("_work Slalom 1.svm", SetupRole::Working, None);
    let (edited, p_edited) = write("_work Slalom 2.svm", SetupRole::Working, None);
    let (gone, p_gone) = write("_work Slalom 3.svm", SetupRole::Working, None);
    let (fin, p_final) = write("Slalom Race.svm", SetupRole::Final, Some("Race"));
    std::fs::write(&p_edited, b"[GENERAL]\r\nNotes=\"tweaked in the garage\"\r\n").unwrap();
    std::fs::remove_file(&p_gone).unwrap();

    let c = store.prune_candidates(Some((&stint.signature, &stint.meta.layout))).unwrap();
    assert_eq!(c.iter().map(|c| (c.id, c.modified_in_garage)).collect::<Vec<_>>(), [(untouched, false), (edited, true)]);
    assert!(store.prune_candidates(Some(("other car", &stint.meta.layout))).unwrap().is_empty());

    let r = store.prune(&[untouched, edited, gone, fin], &[]).unwrap();
    assert_eq!((r.pruned, r.skipped), (vec![p_untouched.clone()], vec![p_edited.clone()]));
    assert!(!p_untouched.exists() && p_edited.exists() && p_final.exists() && own.exists());

    let r = store.prune(&[edited], &[edited]).unwrap();
    assert_eq!(r.pruned, [p_edited.clone()]);
    assert!(!p_edited.exists() && p_final.exists() && own.exists());
    assert!(store.prune_candidates(None).unwrap().is_empty());

    // Single-slot replacement marks the old row pruned and tracks the new bytes_hash.
    let (slot1, p_slot) = write("_work Slalom.svm", SetupRole::Working, None);
    let updated = b"[GENERAL]\r\nNotes=\"revision 2\"\r\n";
    std::fs::write(&p_slot, updated).unwrap();
    let w2 = Written { path: p_slot.clone(), template: Some(own.clone()), changes: Vec::new(), missing: Vec::new(), bytes_hash: fnv1a64_hex(updated) };
    let slot2 = store.replace_working(slot1, &stint, &w2, &CarSetup::default()).unwrap();
    let c = store.prune_candidates(Some((&stint.signature, &stint.meta.layout))).unwrap();
    assert_eq!(c.iter().map(|c| (c.id, c.modified_in_garage)).collect::<Vec<_>>(), [(slot2, false)]);
}

/* The Safe trim on the Porsche 911 GT3 R's latest stints per layout,
   through the store: every phase it moves ends predicted at more
   understeer than measured, it never moves GT3 front ride height, and it
   changes nothing but the solver's balance moves.  */
#[test]
#[ignore = "requires local LMU recordings (PITWALL_TELEMETRY_DIR)"]
fn real_safe_trim_adds_understeer() {
    use crate::chassis::CornerPhase;
    use crate::lmu::scales::CarScales;
    use crate::opt::pack::{trim_setup, Trim};
    use crate::opt::space::DimKind;
    use crate::telemetry::TelemetrySource;
    use crate::testdata::local_recordings;
    use std::collections::BTreeMap;
    const PORSCHE: &str = "6b630ff63cba95bd";
    let mut latest: BTreeMap<String, PathBuf> = BTreeMap::new();
    for path in local_recordings() {
        let Ok(meta) = DuckDbRecording::open(&path).and_then(|r| r.metadata()) else { continue };
        if meta.setup.signature() == PORSCHE {
            latest.insert(meta.layout, path);
        }
    }
    let tmp = TempDir::new("safe");
    let store = tmp.store();
    let (mut planned, mut moved_any) = (0, false);
    for path in latest.values() {
        let to = tmp.telemetry().join(path.file_name().unwrap());
        std::fs::copy(path, &to).unwrap();
        let s = store.import(&to).unwrap();
        if !s.usable().is_some_and(|m| m.laps.iter().any(|l| l.is_flying())) {
            continue;
        }
        let Some(p) = store.plan_safe(&s.file_name).unwrap() else { continue };
        planned += 1;
        let sol = &p.proposal.solution;
        println!("{} @ {}: {:?}", s.meta.car_name, s.meta.layout, sol.changes.iter().map(|c| (c.kind, c.to - c.from)).collect::<Vec<_>>());
        assert!(sol.changes.iter().all(|c| c.kind != DimKind::RideHeightFront), "{}: moved GT3 front ride height", s.meta.layout);
        assert!(sol.chosen.band_excess <= sol.base.band_excess + 1e-9);
        let cornering = |f: &dyn Fn(&crate::opt::solve::CellPrediction) -> f64| -> f64 {
            sol.chosen.cells.iter().filter(|c| c.cell.phase != CornerPhase::Braking).map(|c| c.weight * f(c)).sum()
        };
        if !sol.changes.is_empty() {
            moved_any = true;
            let (before, after) = (cornering(&|c| c.measured_ua.raw()), cornering(&|c| c.predicted_ua.raw()));
            assert!(after > before, "{}: Safe took understeer away ({before:.3} -> {after:.3})", s.meta.layout);
        }
        let safe = trim_setup(Trim::Safe, &s.meta.setup, &CarScales::default(), &Default::default(), Some(&p.proposal));
        let keys: Vec<&str> = sol.changes.iter().flat_map(|c| c.kind.keys().iter().copied()).collect();
        for (k, v) in &safe.params {
            assert!(keys.contains(&k.as_str()) || v.value == s.meta.setup.params[k].value, "{}: Safe moved {k}", s.meta.layout);
        }
    }
    assert!(planned > 0 && moved_any, "no Porsche stint gave a Safe trim to check");
}

#[test]
fn newly_driven_stint_starts_with_centred_feel_sliders() {
    use crate::opt::solve::Toggles;
    use crate::opt::target::Sliders;
    use crate::screens::setup::target_view;
    use crate::units::Degrees;

    let tmp = TempDir::new("sliders_reset");
    let first_path = tmp.telemetry().join("Slalom_P_2026-11-13T16_00_00Z.duckdb");
    let second_path = tmp.telemetry().join("Slalom_P_2026-11-13T16_30_00Z.duckdb");
    write_recording(&first_path, 1.25);
    write_recording(&second_path, 1.25);

    let store = tmp.store();
    let first = store.import(&first_path).unwrap();
    let moved = Sliders { front: Degrees::new(-0.25), rear: Degrees::new(0.25), fast: Degrees::new(0.15) };
    store.set_sliders(&first.file_name, moved).unwrap();
    assert_eq!(store.sliders(&first.file_name).unwrap(), moved);

    let second = store.import(&second_path).unwrap();
    assert_eq!(store.sliders(&second.file_name).unwrap(), Sliders::default());
    let tg = target_view(&store, second.id).unwrap().expect("target view for new stint");
    assert_eq!((tg.front, tg.rear, tg.fast), (0.0, 0.0, 0.0));
    let plan = store.plan_for(&second.file_name, Toggles::default()).unwrap().expect("plan for new stint");
    assert_eq!(plan.proposal.target.sliders, Sliders::default());
    assert_eq!(store.sliders(&first.file_name).unwrap(), moved, "earlier stint lost its saved sliders");
}
