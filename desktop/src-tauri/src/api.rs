//! The UI's API over Tauri IPC: one `api` command taking the same paths and
//! JSON bodies the web UI sends the Python server ("/api/stints?session=5";
//! a body makes it a POST), so web/ runs unchanged against either. Replies
//! are the screen payloads from `pitwall::screens`; an error is a message.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pitwall::chassis::CarClass;
use pitwall::lmu::builds::format_recording_time;
use pitwall::lmu::paths::LmuPaths;
use pitwall::lmu::scales::model_of;
use pitwall::lmu::svm::{best_match_in, next_free_name, SvmFile};
use pitwall::lmu::templates::{car_name, feel_text, lap_text, render, short_track, short_tracks, FINAL_NAME, NOTES, WORK_NAME};
use pitwall::lmu::tracks::resolve_folder_in;
use pitwall::lmu::writer::{revision_name, slot_name, write_proposal, write_proposal_named, write_proposal_replace, WriteError, MIN_TEMPLATE_SCORE};
use pitwall::metrics::METRICS_VERSION;
use pitwall::opt::pack::Trim;
use pitwall::opt::solve::{SearchStage, Toggles};
use pitwall::opt::target::{FeelAxis, Sliders, RANGE_STEPS};
use pitwall::screens::driver::profile;
use pitwall::screens::history::{lap_rows, session_stints};
use pitwall::screens::setup::{histograms, pack_with, proposal_with, proposal_with_progress, target_view, ChangeRow, KerbFilter, ProposalPayload};
use pitwall::screens::trackmap::track_map;
use pitwall::store::{PruneCandidate, Rating, SetupRole, Store, StoredStint};
use pitwall::units::Degrees;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::{unix_now, App};

type Reply = Result<Value, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn to_json(v: impl Serialize) -> Reply {
    serde_json::to_value(v).map_err(err)
}

// URL query decoding: '+' is a space, %XX a byte.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|&c| char::from(c).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'+', ..) => out.push(b' '),
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 2;
            }
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Query(HashMap<String, String>);

impl Query {
    fn parse(q: &str) -> Self {
        Self(q.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (decode(k), decode(v))).collect())
    }

    fn get(&self, k: &str) -> Option<&str> {
        self.0.get(k).map(String::as_str)
    }

    fn need<T: std::str::FromStr>(&self, k: &str) -> Result<T, String> {
        self.get(k).ok_or_else(|| format!("bad request: missing {k}"))?.parse().map_err(|_| format!("bad request: {k}"))
    }
}

fn field<T: serde::de::DeserializeOwned>(body: &Value, k: &str) -> Result<T, String> {
    serde_json::from_value(body.get(k).cloned().ok_or_else(|| format!("bad request: missing {k}"))?).map_err(|e| format!("bad request: {k}: {e}"))
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ProgressEvent {
    pub stint: i64,
    pub stage: SearchStage,
    pub step: usize,
    pub max_steps: usize,
    pub candidates: usize,
    pub fraction: f64,
    pub elapsed_ms: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn call(app: &Arc<App>, path: &str, body: Option<Value>) -> Reply {
    call_with_progress(app, path, body, &|_| {})
}

pub fn call_with_progress(app: &Arc<App>, path: &str, body: Option<Value>, on_progress: &dyn Fn(ProgressEvent)) -> Reply {
    let (route, q) = path.split_once('?').unwrap_or((path, ""));
    let q = Query::parse(q);
    match (route, body) {
        ("/api/health", None) => Ok(json!({"ok": true, "ui": "tauri"})),
        ("/api/state", None) => Ok(json!({"ui": crate::webdir::stamp(), "watcher": *app.status(), "live": open_session(app)?, "recomputing": app.status().recomputing,
                                          "update": *app.updates.state()})),
        ("/api/live", None) => to_json(open_session(app)?),
        ("/api/sessions", None) => {
            let snap = app.session_snapshot().map_err(err)?;
            let vehicles = app.store().vehicles().map_err(err)?;
            Ok(json!({"sessions": snap.sessions, "vehicles": vehicles}))
        }
        ("/api/stints", None) => to_json(session_stints(&app.store(), q.need("session")?).map_err(err)?.ok_or("no such session")?),
        ("/api/welcome", None) => {
            let snap = app.session_snapshot().map_err(err)?;
            let f = &snap.facts;
            Ok(json!({"fact": (!f.is_empty()).then(|| f[(unix_now() as usize) % f.len()].clone())}))
        }
        ("/api/trackmap", None) => {
            let layout = match q.get("layout") {
                Some(l) => l.to_string(),
                None => q.get("context").and_then(|c| c.split_once('|')).map(|(_, l)| l.to_string()).ok_or("bad request: context")?,
            };
            let map = track_map(&app.store(), &layout, &app.telemetry()?).map_err(err)?;
            Ok(json!({"layout": layout, "map": map}))
        }
        ("/api/lap", None) => lap(app, q.need("stint")?, q.need("seq")?),
        ("/api/proposal", None) => {
            let t0 = Instant::now();
            let stint: i64 = q.need("stint")?;
            on_progress(ProgressEvent {
                stint,
                stage: SearchStage::Loading,
                step: 0,
                max_steps: 0,
                candidates: 0,
                fraction: 0.05,
                elapsed_ms: 0,
            });
            let (stamp, saved) = app.saved_setups_stamped();
            let store = app.store();
            let mut emit = |ev: pitwall::opt::solve::SearchProgress| {
                on_progress(ProgressEvent {
                    stint,
                    stage: ev.stage,
                    step: ev.step,
                    max_steps: ev.max_steps,
                    candidates: ev.candidates,
                    fraction: ev.fraction,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                });
            };
            let p = proposal_with_progress(&store, stint, Toggles::default(), |sig| app.scales_of(&store, sig, &saved, stamp), &mut emit)
                .map_err(err)?
                .ok_or("no proposal for this stint")?;
            let mut out = to_json(&p)?;
            // What writing would produce: the file name and garage notes, or why it cannot.
            if !p.changes.is_empty() {
                let settings_dir = app.paths.as_ref().map(LmuPaths::settings);
                let d = draft(settings_dir.as_deref(), &store, &saved, &p)?;
                match &d.file {
                    Ok(f) => out["target"] = json!({"file": f.file_name().map(|n| n.to_string_lossy().into_owned()), "notes": d.notes}),
                    Err(why) => out["error"] = json!(why),
                }
            }
            out["search_ms"] = json!(t0.elapsed().as_millis() as u64);
            Ok(out)
        }
        ("/api/histograms", None) => {
            let kerbs = match q.get("kerbs").unwrap_or("off") {
                "on" => KerbFilter::On,
                "both" => KerbFilter::Both,
                _ => KerbFilter::Off,
            };
            let s = app.store().stint_by_id(q.need("stint")?).map_err(err)?.ok_or("no such stint")?;
            let m = s.usable().ok_or("unusable stint")?;
            to_json(histograms(m, kerbs, q.get("bin").and_then(|b| b.parse().ok()).unwrap_or(25.0)))
        }
        ("/api/driver", None) => to_json(profile(&app.store()).map_err(err)?),
        ("/api/settings", None) => settings(app),
        ("/api/about", None) => about(app),
        ("/api/feedback", Some(b)) => feedback(app, field(&b, "stint")?, &field::<String>(&b, "axis")?, field(&b, "value")?),
        ("/api/lock", Some(b)) => {
            let stint: i64 = field(&b, "stint")?;
            let store = app.store();
            let file = file_of(&store, stint)?;
            let (base, _) = store.resolve_base(&file).map_err(err)?.ok_or("no proposal for this stint")?;
            store.lock_fingerprint(&base).map_err(err)?;
            store.set_sliders(&file, Sliders::default()).map_err(err)?;
            if base.file_name != file {
                store.set_sliders(&base.file_name, Sliders::default()).map_err(err)?;
            }
            let tg = target_view(&store, stint).map_err(err)?.ok_or("no proposal for this stint")?;
            Ok(json!({"target": tg}))
        }
        ("/api/forget", Some(b)) => Ok(json!({"forgotten": app.store().forget_fingerprint(&field::<String>(&b, "car_key")?).map_err(err)?})),
        ("/api/rating", Some(b)) => rating(app, &b),
        ("/api/pack", None) => pack_view(app, q.need("stint")?),
        ("/api/pack-write", Some(b)) => pack_write(
            app,
            field(&b, "stint")?,
            &field::<Vec<Trim>>(&b, "trims")?,
            &field::<Vec<i64>>(&b, "prune")?,
            &field::<Vec<i64>>(&b, "force").unwrap_or_default(),
            b.get("lock_fingerprint").and_then(Value::as_bool).unwrap_or(false),
        ),
        ("/api/working-setups", None) => working_setups(app),
        ("/api/working-cleanup", Some(b)) => working_cleanup(
            app,
            &field::<Vec<i64>>(&b, "prune")?,
            &field::<Vec<i64>>(&b, "force").unwrap_or_default(),
        ),
        ("/api/livery", Some(b)) => livery(app, &field::<String>(&b, "livery")?, &field::<String>(&b, "vehicle")?),
        ("/api/import", Some(_)) => Ok(json!({"imported": app.import_now()?})),
        ("/api/settings", Some(b)) => {
            {
                let store = app.store();
                if let Some(u) = b.get("units").and_then(Value::as_object) {
                    let mut units: Units = store.setting("units").map_err(err)?.unwrap_or_default();
                    for (k, choices) in [("speed", SPEEDS), ("temp", TEMPS), ("pressure", PRESSURES)] {
                        if let Some(v) = u.get(k).and_then(Value::as_str).filter(|v| choices.contains(v)) {
                            *units.get_mut(k) = v.to_string();
                        }
                    }
                    store.put_setting("units", &units).map_err(err)?;
                }
                if let Some(t) = b.get("templates").and_then(Value::as_object) {
                    let mut templates: HashMap<String, String> = store.setting("templates").map_err(err)?.unwrap_or_default();
                    for k in ["name", "final", "notes"] {
                        if let Some(v) = t.get(k).and_then(Value::as_str) {
                            templates.insert(k.to_string(), v.trim().to_string());
                        }
                    }
                    // An empty name falls back to the default (a file needs one); empty notes stay empty.
                    templates.retain(|k, v| k == "notes" || !v.is_empty());
                    store.put_setting("templates", &templates).map_err(err)?;
                }
                for key in ["cleanup_working", "single_working_slot"] {
                    if let Some(v) = b.get(key).and_then(Value::as_bool) {
                        store.put_setting(key, &v).map_err(err)?;
                    }
                }
            }
            settings(app)
        }
        ("/api/recompute", Some(_)) => {
            if app.status().recomputing {
                return Ok(json!({"started": false}));
            }
            app.status().recomputing = true;
            let a = app.clone();
            std::thread::spawn(move || {
                let r = a.recompute(true);
                let mut st = a.status();
                st.recomputing = false;
                match r {
                    Ok(n) => st.recomputed = Some(n),
                    Err(e) => st.last_error = Some(e),
                }
            });
            Ok(json!({"started": true}))
        }
        ("/api/open-folder", Some(b)) => {
            let which: String = field(&b, "which")?;
            let path = folders(app).into_iter().find(|(k, _)| *k == which).and_then(|(_, p)| p).ok_or_else(|| format!("unknown folder {which}"))?;
            let folder = if path.is_file() { path.parent().map(std::path::Path::to_path_buf).unwrap_or(path) } else { path };
            std::process::Command::new("explorer").arg(&folder).spawn().map_err(err)?;
            Ok(json!({"opened": folder}))
        }
        ("/api/write", Some(b)) => write(app, field(&b, "stint")?, &field::<String>(&b, "signature")?),
        ("/api/locks", Some(b)) => {
            let (stint, keys, locked): (i64, Vec<String>, bool) = (field(&b, "stint")?, field(&b, "keys")?, b.get("locked").and_then(Value::as_bool).unwrap_or(true));
            let store = app.store();
            let (base, _) = store.resolve_base(&file_of(&store, stint)?).map_err(err)?.ok_or("no proposal for this stint")?;
            for k in &keys {
                store.set_lock(&base.signature, &base.meta.layout, k, locked).map_err(err)?;
            }
            let locks = store.locks(&base.signature, &base.meta.layout).map_err(err)?;
            Ok(json!({"context": format!("{}|{}", base.meta.car_name, base.meta.layout), "locks": locks}))
        }
        (route, _) => Err(format!("not found: {route}")),
    }
}

fn file_of(store: &Store, stint: i64) -> Result<String, String> {
    Ok(store.stint_by_id(stint).map_err(err)?.ok_or("no such stint")?.file_name)
}

// The session open in LMU and the stored session it belongs to, if imported yet.
fn open_session(app: &App) -> Reply {
    let live = app.live.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(car) = live.car.filter(|_| live.state == "live") else {
        return Ok(json!({"state": live.state, "vehicle": null, "track": null, "session": null, "context": null}));
    };
    let snap = app.session_snapshot().map_err(err)?;
    let found = snap
        .sessions
        .iter()
        .find(|s| Some(&s.car_name) == car.vehicle.as_ref() && car.track.as_ref().is_some_and(|t| *t == s.track || *t == s.layout));
    Ok(json!({
        "state": "live", "vehicle": car.vehicle, "track": car.track, "session_name": car.session,
        "in_garage": car.in_garage, "laps_completed": car.laps_completed, "best_lap": car.best_lap,
        "session": found.map(|s| s.id), "context": found.map(|s| s.context.as_str()),
    }))
}

fn lap(app: &App, stint: i64, seq: usize) -> Reply {
    let s = app.store().stint_by_id(stint).map_err(err)?.ok_or("no such stint")?;
    let row = s.usable().and_then(|m| lap_rows(m).into_iter().nth(seq)).ok_or_else(|| format!("stint {stint} has no lap {seq}"))?;
    let trace = app.trace(stint, seq)?.ok_or_else(|| format!("stint {stint} has no lap {seq}"))?;
    Ok(json!({"stint": stint, "seq": seq, "lap": row.lap, "time": row.time, "clean": row.clean, "off_track": row.off_track,
              "setup_name": null, "metrics": {}, "trace": *trace}))
}

fn feedback(app: &App, stint: i64, axis: &str, value: f64) -> Reply {
    let axis = match axis {
        "front" => FeelAxis::Front,
        "rear" => FeelAxis::Rear,
        "fast" => FeelAxis::Fast,
        other => return Err(format!("bad request: axis {other}")),
    };
    let store = app.store();
    let s = store.stint_by_id(stint).map_err(err)?.ok_or("no such stint")?;
    let span = CarClass::parse(&s.meta.car_class).feel_step().raw() * RANGE_STEPS;
    let now: Sliders = store.sliders(&s.file_name).map_err(err)?;
    store.set_sliders(&s.file_name, now.with(axis, Degrees::new(value.clamp(-span, span)))).map_err(err)?;
    let tg = target_view(&store, stint).map_err(err)?.ok_or("no proposal for this stint")?;
    Ok(json!({"target": tg}))
}

fn rating(app: &App, b: &Value) -> Reply {
    let name: String = field(b, "file_name")?;
    let store = app.store();
    let mut r: Rating = store.rating(&name).map_err(err)?.unwrap_or_default();
    if let Some(v) = b.get("lockups").and_then(Value::as_bool) {
        r.lockups = v;
    }
    if let Some(v) = b.get("kerbs_unstable").and_then(Value::as_bool) {
        r.kerbs_unstable = v;
    }
    if let Some(v) = b.get("undrivable") {
        r.undrivable = v.as_bool();
    }
    if let Some(v) = b.get("note") {
        r.note = v.as_str().map(str::to_string);
    }
    store.set_rating(&name, &r).map_err(err)?;
    Ok(json!({"rating": r}))
}

const SPEEDS: &[&str] = &["km/h", "mph"];
const TEMPS: &[&str] = &["°C", "°F"];
const PRESSURES: &[&str] = &["kPa", "psi"];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Units {
    speed: String,
    temp: String,
    pressure: String,
}

impl Default for Units {
    fn default() -> Self {
        Self { speed: SPEEDS[0].into(), temp: TEMPS[0].into(), pressure: PRESSURES[0].into() }
    }
}

impl Units {
    fn get_mut(&mut self, k: &str) -> &mut String {
        match k {
            "speed" => &mut self.speed,
            "temp" => &mut self.temp,
            _ => &mut self.pressure,
        }
    }
}

fn folders(app: &App) -> Vec<(&'static str, Option<std::path::PathBuf>)> {
    let p = app.paths.as_ref();
    vec![
        ("install", p.map(|p| p.root.clone())),
        ("telemetry", p.map(|p| p.telemetry())),
        ("settings", p.map(|p| p.settings())),
        ("database", Some(app.db_path.clone())),
    ]
}

fn settings(app: &App) -> Reply {
    let snap = app.session_snapshot().map_err(err)?;
    let store = app.store();
    let units: Units = store.setting("units").map_err(err)?.unwrap_or_default();
    let templates: HashMap<String, String> = store.setting("templates").map_err(err)?.unwrap_or_default();
    let sig_classes = store.signature_classes().map_err(err)?;
    let mut classes: Vec<&str> = Vec::new();
    for s in snap.sessions.iter().filter(|s| s.laps > 0) {
        if !classes.contains(&s.car_class.as_str()) {
            classes.push(&s.car_class);
        }
    }
    let fps: Vec<Value> = store
        .active_fingerprints()
        .map_err(err)?
        .into_iter()
        .map(|f| json!({"car_key": f.signature, "car_name": f.car_name, "car_class": sig_classes.get(&f.signature), "layout": f.layout,
                        "created_at": format_recording_time(f.locked_at)}))
        .collect();
    let cleanup_working: bool = store.setting("cleanup_working").map_err(err)?.unwrap_or(true);
    let single_working_slot: bool = store.setting("single_working_slot").map_err(err)?.unwrap_or(false);
    let working_count = store.prune_candidates(None).map_err(err)?.len();
    let st = app.status().clone();
    Ok(json!({
        "units": units,
        "unit_choices": {"speed": SPEEDS, "temp": TEMPS, "pressure": PRESSURES},
        "short_tracks": short_tracks().collect::<HashMap<_, _>>(),
        "folders": folders(app).into_iter().map(|(k, p)| json!({"which": k, "path": p})).collect::<Vec<_>>(),
        "classes": classes.into_iter().map(|c| json!({"car_class": c})).collect::<Vec<_>>(),
        "fingerprints": fps,
        "recomputing": st.recomputing,
        "recomputed": st.recomputed,
        "cleanup_working": cleanup_working,
        "single_working_slot": single_working_slot,
        "working_count": working_count,
        "templates": {"name": templates.get("name"), "final": templates.get("final"), "notes": templates.get("notes"),
                      "default_name": WORK_NAME, "default_final": FINAL_NAME, "default_notes": NOTES},
    }))
}

// The driver's pick of vehicle for a livery LMU's car list lacks; its stints are re-analysed.
fn livery(app: &App, livery: &str, folder: &str) -> Reply {
    let store = app.store();
    let vehicle = store.vehicles().map_err(err)?.into_iter().find(|v| v.folder == folder).ok_or_else(|| format!("unknown vehicle {folder}"))?;
    let changed = store.note_liveries(&HashMap::from([(livery.to_string(), vehicle)])).map_err(err)?;
    if changed > 0 {
        app.relabelled.store(true, std::sync::atomic::Ordering::Relaxed);
        app.bump_data_gen();
    }
    Ok(json!({"changed": changed}))
}

fn about(app: &App) -> Reply {
    let snap = app.session_snapshot().map_err(err)?;
    let recordings = app.store().imported().map_err(err)?.len();
    Ok(json!({"version": env!("CARGO_PKG_VERSION"), "build": app.build, "metrics_version": METRICS_VERSION,
              "database": app.db_path, "recordings": recordings, "laps": snap.complete_laps}))
}

// A proposal ready to write: its template fields, notes, and destination file.
struct Draft {
    name: String,
    file_fields: HashMap<&'static str, String>,
    notes: String,
    single_slot: bool,
    // Latest untouched working file in the track folder when single_working_slot is enabled.
    replace: Option<(i64, PathBuf)>,
    // Where it would be written, or why it cannot be.
    file: Result<PathBuf, String>,
}

fn reusable_slot(store: &Store, base: &StoredStint, folder: Option<&PathBuf>) -> Result<Option<(i64, PathBuf)>, String> {
    let Some(dir) = folder else { return Ok(None) };
    let candidates = store.prune_candidates(Some((&base.signature, &base.meta.layout))).map_err(err)?;
    Ok(candidates
        .into_iter()
        .rev()
        .find(|c| !c.modified_in_garage && c.path.parent() == Some(dir.as_path()))
        .map(|c| (c.id, c.path)))
}

fn draft(settings_dir: Option<&Path>, store: &Store, saved: &[SvmFile], p: &ProposalPayload) -> Result<Draft, String> {
    let naming = Naming::of(settings_dir, store, saved, &p.base)?;
    let tg = &p.plan.target;
    let changes = changes_text(&p.changes);
    let feel = feel_text(tg.front, tg.rear, tg.fast);
    let templates: HashMap<String, String> = store.setting("templates").map_err(err)?.unwrap_or_default();
    let single_slot: bool = store.setting("single_working_slot").map_err(err)?.unwrap_or(false);
    let name = templates.get("name").map_or(WORK_NAME, String::as_str).to_string();
    let notes = render(templates.get("notes").map_or(NOTES, String::as_str), &naming.fields(false, &feel, &changes, ""));
    let file_fields = naming.fields(true, &feel, &changes, "");
    let replace = if single_slot { reusable_slot(store, &p.base, naming.folder.as_ref().ok())? } else { None };
    let file = match (&replace, single_slot) {
        (Some((_, path)), true) => Ok(path.clone()),
        (None, true) => naming.file_slot(&name, &file_fields),
        _ => naming.file(&name, &file_fields),
    };
    Ok(Draft { name, file_fields, notes, single_slot, replace, file })
}

// "Rear wing 5 → 3: less; …" for the {changes} field.
fn changes_text(rows: &[ChangeRow]) -> String {
    rows.iter()
        .map(|c| {
            let line = format!("{} {} → {}{}", c.name, c.before_text, if c.approx { "≈ " } else { "" }, c.after_text);
            if c.reason.is_empty() { line } else { format!("{line}: {}", c.reason) }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn working_row(c: &PruneCandidate) -> Value {
    json!({
        "id": c.id,
        "file": c.path.file_name().map(|n| n.to_string_lossy().into_owned()),
        "folder": c.path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()),
        "modified": c.modified_in_garage,
        "written_at": format_recording_time(c.written_at),
    })
}

fn working_setups(app: &App) -> Reply {
    let working: Vec<Value> = app.store().prune_candidates(None).map_err(err)?.iter().map(working_row).collect();
    Ok(json!({"working": working}))
}

fn working_cleanup(app: &App, prune: &[i64], force: &[i64]) -> Reply {
    let report = app.store().prune(prune, force).map_err(err)?;
    let names = |v: &[PathBuf]| v.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect::<Vec<_>>();
    Ok(json!({"pruned": names(&report.pruned), "skipped": names(&report.skipped)}))
}

/* The Finalize dialog for `stint`: each trim's changes and file name, and
   the working setups of its car and layout that cleanup may delete.  */
fn pack_view(app: &App, stint: i64) -> Reply {
    let (stamp, saved) = app.saved_setups_stamped();
    let store = app.store();
    let p = pack_with(&store, stint, |sig| app.scales_of(&store, sig, &saved, stamp))
        .map_err(err)?
        .ok_or("no such stint")?;
    let settings_dir = app.paths.as_ref().map(LmuPaths::settings);
    let naming = Naming::of(settings_dir.as_deref(), &store, &saved, &p.base)?;
    let templates: HashMap<String, String> = store.setting("templates").map_err(err)?.unwrap_or_default();
    let cleanup_working: bool = store.setting("cleanup_working").map_err(err)?.unwrap_or(true);
    let name = templates.get("final").map_or(FINAL_NAME, String::as_str);
    let trims: Vec<Value> = p
        .trims
        .iter()
        .map(|t| {
            let file = naming.file(name, &naming.fields(true, "", "", t.label));
            json!({"trim": t.trim, "label": t.label, "changes": t.changes, "why": t.why,
                   "file": file.as_ref().ok().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()), "error": file.err()})
        })
        .collect();
    let working: Vec<Value> = p.working.iter().map(working_row).collect();
    Ok(json!({"stint": p.stint_id, "trims": trims, "working": working, "cleanup_working": cleanup_working}))
}

/* Writes the chosen trims as final setups into the stint's track Settings folder,
   then deletes the chosen working setups (pitwall::store::Store::prune).  */
fn pack_write(app: &App, stint: i64, trims: &[Trim], prune: &[i64], force: &[i64], lock_fingerprint: bool) -> Reply {
    let (stamp, saved) = app.saved_setups_stamped();
    let store = app.store();
    let p = pack_with(&store, stint, |sig| app.scales_of(&store, sig, &saved, stamp))
        .map_err(err)?
        .ok_or("no such stint")?;
    let settings_dir = app.paths.as_ref().map(LmuPaths::settings);
    let naming = Naming::of(settings_dir.as_deref(), &store, &saved, &p.base)?;
    let templates: HashMap<String, String> = store.setting("templates").map_err(err)?.unwrap_or_default();
    let name = templates.get("final").map_or(FINAL_NAME, String::as_str);
    let notes_tpl = templates.get("notes").map_or(NOTES, String::as_str);
    let mut written = Vec::new();
    for t in p.trims.iter().filter(|t| trims.contains(&t.trim)) {
        let folder = naming.folder.as_ref().map_err(String::clone)?;
        let changes = changes_text(&t.changes);
        let notes = format!("{}. {}", t.label, render(notes_tpl, &naming.fields(false, "", &changes, t.label)));
        let w = write_proposal(&saved, &p.base.meta.setup, &t.setup, &p.scales, folder, name, &naming.fields(true, "", &changes, t.label), &notes).map_err(err)?;
        store.record_written(&p.base, &w, &t.setup, SetupRole::Final, Some(t.label)).map_err(err)?;
        written.push(w.path.file_name().map(|n| n.to_string_lossy().into_owned()));
    }
    if lock_fingerprint {
        store.lock_fingerprint(&p.base).map_err(err)?;
        store.set_sliders(&p.base.file_name, Sliders::default()).map_err(err)?;
        if let Ok(file) = file_of(&store, stint) {
            if file != p.base.file_name {
                store.set_sliders(&file, Sliders::default()).map_err(err)?;
            }
        }
    }
    let report = store.prune(prune, force).map_err(err)?;
    let names = |v: &[PathBuf]| v.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect::<Vec<_>>();
    Ok(json!({"written": written, "pruned": names(&report.pruned), "skipped": names(&report.skipped)}))
}

// What setup names and notes are built from, for a stint of one car and layout.
struct Naming {
    track: String,
    car: String,
    class: String,
    stamp: String,
    stint: String,
    best: Option<f64>,
    build: String,
    // The stint's resolved Settings track folder, or why writing cannot target one.
    folder: Result<PathBuf, String>,
}

impl Naming {
    fn of(settings_dir: Option<&Path>, store: &Store, saved: &[SvmFile], base: &StoredStint) -> Result<Self, String> {
        let track_folder = settings_dir.and_then(|d| resolve_folder_in(&base.meta.track, &base.meta.layout, d));
        let template = best_match_in(&base.meta.setup, saved, MIN_TEMPLATE_SCORE, track_folder.as_deref()).map(|(_, f)| f);
        let same_place = store.stint_ids_of(&base.signature, &base.meta.layout).map_err(err)?;
        let folder = match (template, track_folder) {
            (None, _) => Err(WriteError::NoTemplate.to_string()),
            (Some(_), Some(dir)) => Ok(dir),
            (Some(_), None) => Err(WriteError::NoTrackFolder(base.meta.track.clone()).to_string()),
        };
        Ok(Self {
            track: short_track(&base.meta.track).to_string(),
            car: template.and_then(|f| model_of(&f.vehicle_class())).as_deref().map(car_name).unwrap_or_default(),
            class: base.meta.car_class.clone(),
            stamp: format_recording_time(unix_now() as i64),
            stint: same_place.iter().position(|&id| id == base.id).map_or_else(String::new, |i| (i + 1).to_string()),
            best: base.usable().and_then(|m| lap_rows(m).into_iter().filter(|l| l.complete && !l.in_pits).map(|l| l.time).min_by(f64::total_cmp)),
            build: store.builds().map_err(err)?.current().map(|b| b.id.clone()).unwrap_or_default(),
            folder,
        })
    }

    fn fields(&self, for_file: bool, feel: &str, changes: &str, variant: &str) -> HashMap<&'static str, String> {
        HashMap::from([
            ("track", self.track.clone()),
            ("car", self.car.clone()),
            ("class", self.class.clone()),
            ("date", self.stamp[..10].to_string()),
            ("time", self.stamp[11..16].replace('_', "-")),
            ("stint", self.stint.clone()),
            ("lap", self.best.map(|t| lap_text(t, for_file)).unwrap_or_default()),
            ("feel", feel.to_string()),
            ("changes", changes.to_string()),
            ("variant", variant.to_string()),
            ("build", self.build.clone()),
        ])
    }

    // Where a write of `name` would go, or why it cannot be written.
    fn file(&self, name: &str, fields: &HashMap<&'static str, String>) -> Result<PathBuf, String> {
        let folder = self.folder.as_ref().map_err(String::clone)?;
        Ok(next_free_name(folder, |n| revision_name(name, fields, n)))
    }

    fn file_slot(&self, name: &str, fields: &HashMap<&'static str, String>) -> Result<PathBuf, String> {
        let folder = self.folder.as_ref().map_err(String::clone)?;
        Ok(next_free_name(folder, |n| slot_name(name, fields, n)))
    }
}

/* Writes the proposal shown for `stint` into its track's Settings folder,
   unless it changed since (its signature differs) or has no changes.  */
fn write(app: &App, stint: i64, signature: &str) -> Reply {
    let (stamp, saved) = app.saved_setups_stamped();
    let store = app.store();
    let p = proposal_with(&store, stint, Toggles::default(), |sig| app.scales_of(&store, sig, &saved, stamp))
        .map_err(err)?
        .ok_or("no proposal for this stint")?;
    if p.signature != signature {
        return Err("The proposal changed since it was shown; check it and write again.".into());
    }
    if p.changes.is_empty() {
        return Err("Nothing to change".into());
    }
    let settings_dir = app.paths.as_ref().map(LmuPaths::settings);
    let d = draft(settings_dir.as_deref(), &store, &saved, &p)?;
    let target = d.file.as_ref().map_err(String::clone)?;
    let folder = target.parent().ok_or_else(|| WriteError::NoTrackFolder(p.base.meta.track.clone()).to_string())?;
    let written = match (&d.replace, d.single_slot) {
        (Some((old_id, target)), true) => {
            let w = write_proposal_replace(&saved, &p.base.meta.setup, &p.proposed, &p.scales, target, &d.notes).map_err(err)?;
            store.replace_working(*old_id, &p.base, &w, &p.proposed).map_err(err)?;
            w
        }
        (None, true) => {
            let w = write_proposal_named(&saved, &p.base.meta.setup, &p.proposed, &p.scales, folder, |n| slot_name(&d.name, &d.file_fields, n), &d.notes).map_err(err)?;
            store.record_written(&p.base, &w, &p.proposed, SetupRole::Working, None).map_err(err)?;
            w
        }
        _ => {
            let w = write_proposal(&saved, &p.base.meta.setup, &p.proposed, &p.scales, folder, &d.name, &d.file_fields, &d.notes).map_err(err)?;
            store.record_written(&p.base, &w, &p.proposed, SetupRole::Working, None).map_err(err)?;
            w
        }
    };
    Ok(json!({
        "file": written.path.file_name().map(|n| n.to_string_lossy().into_owned()),
        "folder": written.path.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()),
        "path": written.path, "changes": p.changes.len(), "role": "working",
    }))
}
