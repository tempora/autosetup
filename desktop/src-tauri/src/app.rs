//! The desktop app's shared state: the store, the LMU install, the watcher's
//! status, the live session, and caches of the saved setups and lap traces.
//!
//! The store sits behind one mutex. Slow reads of recordings (analysis,
//! traces, track maps) run on copies of LMU's files, and imports analyse
//! outside the lock and only save under it, so the UI keeps answering while
//! the watcher works. Saved setups are re-read when their folders' count or
//! newest file changes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pitwall::lmu::builds::installed_build;
use pitwall::lmu::paths::{game_running, LmuPaths};
use pitwall::lmu::scales::CarScales;
use pitwall::lmu::svm::{read_settings, SvmFile};
use pitwall::screens::history::{facts_from_laps, sessions_from_laps, Session};
use pitwall::screens::trackmap::{lap_trace, track_map, LapTrace};
use pitwall::store::watch::{list, Watcher};
use pitwall::store::{analyse_file, Store, StoreError};
use pitwall::telemetry::duckdb::DuckDbRecording;
use pitwall::telemetry::TelemetryError;
use serde::Serialize;

use crate::live::Live;
use crate::updates::Updates;

pub const WATCH_EVERY: Duration = Duration::from_secs(1);
// Recordings imported per watcher round, newest first.
const IMPORT_BATCH: usize = 8;
const RUNNING_EVERY: Duration = Duration::from_secs(10);
const TRACE_CACHE: usize = 64;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub imported: usize,
    pub last_import: Option<f64>,
    pub last_error: Option<String>,
    pub waiting: Vec<String>,
    pub recomputing: bool,
    pub recomputed: Option<usize>,
}

// Saved setups with the (count, newest change) of their folders when read.
pub type SavedStamp = (usize, SystemTime);
type SavedCache = Option<(SavedStamp, Arc<Vec<SvmFile>>)>;
// (stint, lap, recording size) → trace, oldest first.
type TraceCache = Vec<((i64, usize, u64), Arc<LapTrace>)>;
type ScalesCache = HashMap<String, (u64, SavedStamp, CarScales)>;

// Cached cross-stint aggregates invalidated whenever recordings or liveries change.
pub struct SessionSnapshot {
    pub sessions: Vec<Session>,
    pub facts: Vec<String>,
    pub complete_laps: usize,
}

pub struct App {
    pub store: Mutex<Store>,
    pub paths: Option<LmuPaths>,
    pub db_path: PathBuf,
    pub build: Option<&'static str>,
    pub status: Mutex<Status>,
    pub live: Mutex<Live>,
    pub updates: Updates,
    saved: Mutex<SavedCache>,
    traces: Mutex<TraceCache>,
    sessions_cache: Mutex<Option<(u64, Arc<SessionSnapshot>)>>,
    scales_cache: Mutex<ScalesCache>,
    data_gen: AtomicU64,
    running: Mutex<Option<(bool, Instant)>>,
    // The game's livery list was stored during this run of the game.
    liveries_read: AtomicBool,
    // Liveries changed vehicle: their stints wait for recompute.
    pub relabelled: AtomicBool,
}

pub fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl App {
    pub fn open(db_path: PathBuf, paths: Option<LmuPaths>, build: Option<&'static str>) -> Result<Self, StoreError> {
        let store = Store::open(&db_path)?;
        if let Some(b) = paths.as_ref().and_then(installed_build) {
            store.note_build(&b)?;
        }
        Ok(Self {
            store: Mutex::new(store),
            paths,
            db_path,
            build,
            status: Mutex::new(Status::default()),
            live: Mutex::new(Live::default()),
            updates: Updates::new(env!("CARGO_PKG_VERSION")),
            saved: Mutex::new(None),
            traces: Mutex::new(Vec::new()),
            sessions_cache: Mutex::new(None),
            scales_cache: Mutex::new(HashMap::new()),
            data_gen: AtomicU64::new(0),
            running: Mutex::new(None),
            liveries_read: AtomicBool::new(false),
            relabelled: AtomicBool::new(false),
        })
    }

    pub fn bump_data_gen(&self) {
        self.data_gen.fetch_add(1, Ordering::Release);
    }

    pub fn data_gen(&self) -> u64 {
        self.data_gen.load(Ordering::Acquire)
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn telemetry(&self) -> Result<PathBuf, String> {
        self.paths.as_ref().map(LmuPaths::telemetry).ok_or_else(|| "LMU install not found".to_string())
    }

    // `game_running` asks tasklist (~0.1 s): at most every RUNNING_EVERY.
    pub fn game_running(&self) -> bool {
        let mut r = self.running.lock().unwrap_or_else(|e| e.into_inner());
        match *r {
            Some((v, at)) if at.elapsed() < RUNNING_EVERY => v,
            _ => {
                let v = game_running();
                *r = Some((v, Instant::now()));
                v
            }
        }
    }

    // Every saved setup with its directory stamp, re-read when the Settings folders change.
    pub fn saved_setups_stamped(&self) -> (SavedStamp, Arc<Vec<SvmFile>>) {
        let Some(dir) = self.paths.as_ref().map(LmuPaths::settings) else { return ((0, UNIX_EPOCH), Arc::new(Vec::new())) };
        let stamp = svm_stamp(&dir);
        let mut cache = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        match cache.as_ref() {
            Some((s, files)) if *s == stamp => (*s, files.clone()),
            _ => {
                let files = Arc::new(read_settings(&dir));
                *cache = Some((stamp, files.clone()));
                (stamp, files)
            }
        }
    }

    // Cached CarScales per car model signature, keyed by (data_gen, saved_stamp).
    pub fn scales_of(&self, store: &Store, signature: &str, saved: &[SvmFile], stamp: SavedStamp) -> Result<CarScales, StoreError> {
        let gen = self.data_gen();
        if let Some((g, st, scales)) = self.scales_cache.lock().unwrap_or_else(|e| e.into_inner()).get(signature) {
            if *g == gen && *st == stamp {
                return Ok(scales.clone());
            }
        }
        let setups = store.setups_of(signature)?;
        let scales = CarScales::collect(&setups, saved);
        self.scales_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(signature.to_string(), (gen, stamp, scales.clone()));
        Ok(scales)
    }

    // Cached sessions, facts, and lap totals invalidated whenever recordings or liveries change.
    pub fn session_snapshot(&self) -> Result<Arc<SessionSnapshot>, StoreError> {
        let gen = self.data_gen();
        if let Some((g, snap)) = self.sessions_cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if *g == gen {
                return Ok(snap.clone());
            }
        }
        let (laps, liveries) = {
            let store = self.store();
            (store.stint_laps()?, store.liveries()?)
        };
        let mut sessions = sessions_from_laps(&laps);
        for s in &mut sessions {
            s.model = liveries.get(&s.livery).map(|v| v.name.clone());
        }
        let facts = facts_from_laps(&laps);
        let complete_laps = laps.iter().map(|s| s.laps.iter().filter(|l| l.complete).count()).sum();
        let snap = Arc::new(SessionSnapshot { sessions, facts, complete_laps });
        *self.sessions_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((gen, snap.clone()));
        Ok(snap)
    }

    /* Stores the game's livery list once per run of the game; read again
       after a restart, which may follow an update with new cars.  */
    pub fn sync_liveries(&self, game_running: bool) {
        if !game_running {
            self.liveries_read.store(false, Ordering::Relaxed);
            return;
        }
        if self.liveries_read.load(Ordering::Relaxed) {
            return;
        }
        let Some(list) = crate::live::car_list() else { return };
        match self.store().note_liveries(&list) {
            Ok(changed) => {
                self.liveries_read.store(true, Ordering::Relaxed);
                if changed > 0 {
                    self.relabelled.store(true, Ordering::Relaxed);
                    self.bump_data_gen();
                }
            }
            Err(e) => self.status().last_error = Some(e.to_string()),
        }
    }

    /* Imports up to IMPORT_BATCH recordings `watcher` finds ready; returns
       how many.  Analysis runs without the store lock.  */
    pub fn watch_once(&self, watcher: &mut Watcher, now: f64) -> Result<usize, StoreError> {
        let Ok(dir) = self.telemetry() else { return Ok(0) };
        let entries = match list(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        let stored = self.store().imported()?;
        let ready = watcher.poll(&entries, &stored, self.game_running(), now);
        self.import_names(watcher, &entries, ready.into_iter().take(IMPORT_BATCH))
    }

    // Imports every recording not stored at its current size, at once.
    pub fn import_now(&self) -> Result<usize, String> {
        let dir = self.telemetry()?;
        let entries = list(&dir).map_err(|e| e.to_string())?;
        let stored = self.store().imported().map_err(|e| e.to_string())?;
        let running = self.game_running();
        let todo: Vec<String> = entries
            .iter()
            .filter(|e| stored.get(&e.name) != Some(&e.size) && !(e.wal && running))
            .map(|e| e.name.clone())
            .collect();
        self.import_names(&mut Watcher::default(), &entries, todo.into_iter()).map_err(|e| e.to_string())
    }

    fn import_names(&self, watcher: &mut Watcher, entries: &[pitwall::store::watch::Entry], names: impl Iterator<Item = String>) -> Result<usize, StoreError> {
        let Ok(dir) = self.telemetry() else { return Ok(0) };
        let (mut n, mut waiting) = (0, Vec::new());
        let liveries = self.store().liveries()?;
        for name in names {
            match analyse_file(&dir.join(&name), &liveries) {
                Ok(s) => {
                    self.store().save(&s)?;
                    if let Some(e) = entries.iter().find(|e| e.name == name) {
                        watcher.imported(e);
                    }
                    n += 1;
                }
                Err(StoreError::Telemetry(TelemetryError::Busy(_))) => waiting.push(name),
                Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let mut st = self.status();
        st.waiting = waiting;
        if n > 0 {
            st.imported += n;
            st.last_import = Some(unix_now());
            self.bump_data_gen();
        }
        Ok(n)
    }

    /* Re-analyses stored stints from their recordings: every one with
       `force`, else the stale ones (another metrics version or vehicle).  */
    pub fn recompute(&self, force: bool) -> Result<usize, String> {
        let dir = self.telemetry()?;
        let liveries = self.store().liveries().map_err(|e| e.to_string())?;
        let names: Vec<String> = if force {
            self.store().imported().map_err(|e| e.to_string())?.into_keys().collect()
        } else {
            self.store().stale().map_err(|e| e.to_string())?
        };
        let mut done = 0;
        for name in names {
            let path = dir.join(&name);
            if !path.is_file() || pitwall::telemetry::duckdb::wal_of(&path).exists() {
                continue;
            }
            match analyse_file(&path, &liveries) {
                Ok(s) => {
                    self.store().save(&s).map_err(|e| e.to_string())?;
                    done += 1;
                }
                Err(StoreError::Telemetry(TelemetryError::Busy(_))) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        self.traces.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if done > 0 {
            self.bump_data_gen();
        }
        Ok(done)
    }

    /* A lap's trace, cached; every flying lap of the stint is traced from one
       copy of its recording.  */
    pub fn trace(&self, stint_id: i64, seq: usize) -> Result<Option<Arc<LapTrace>>, String> {
        let dir = self.telemetry()?;
        let s = match self.store().stint_by_id(stint_id).map_err(|e| e.to_string())? {
            Some(s) => s,
            None => return Ok(None),
        };
        let key = (stint_id, seq, s.file_size);
        if let Some(t) = self.traces.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
            return Ok(Some(t.1.clone()));
        }
        let Some(m) = s.usable() else { return Ok(None) };
        if seq >= m.laps.len() {
            return Ok(None);
        }
        let map = track_map(&self.store(), &s.meta.layout, &dir).map_err(|e| e.to_string())?;
        let rec = DuckDbRecording::open_copy(dir.join(&s.file_name)).map_err(|e| e.to_string())?;
        let mut built: HashMap<usize, Arc<LapTrace>> = HashMap::new();
        for (i, lap) in m.laps.iter().enumerate().filter(|(i, l)| *i == seq || l.is_flying()) {
            built.insert(i, Arc::new(lap_trace(&rec, lap, map.as_ref(), &m.geometry).map_err(|e| e.to_string())?));
        }
        let mut cache = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        for (i, t) in &built {
            cache.push(((stint_id, *i, s.file_size), t.clone()));
        }
        let excess = cache.len().saturating_sub(TRACE_CACHE);
        cache.drain(..excess);
        Ok(built.remove(&seq))
    }
}

// (count, newest change) of the saved setups.
fn svm_stamp(dir: &std::path::Path) -> (usize, SystemTime) {
    let files = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|t| t.path().is_dir())
        .flat_map(|t| std::fs::read_dir(t.path()).into_iter().flatten().filter_map(Result::ok))
        .filter(|f| f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("svm")));
    files.fold((0, UNIX_EPOCH), |(n, newest), f| (n + 1, newest.max(f.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH))))
}
