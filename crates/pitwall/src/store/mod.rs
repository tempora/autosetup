/* pitwall's own database (DuckDB, %LOCALAPPDATA%\autosetup\pitwall.duckdb):
   imported stints with their analysed metrics, what the driver said about
   each stint (rating, feel sliders), parameter locks per car and layout,
   locked balance fingerprints, setups written to the garage, app settings,
   and every game build seen.
   A stint is keyed by its LMU file name (unique per outing; it embeds the
   UTC start) and carries a numeric id for the UI.  A file that grew is
   re-imported and replaces its row under the same id; what the driver said
   about it is keyed by the same name and survives.  An
   unusable recording is stored with its reason, so it is not analysed again
   at the same size.  Metrics are cached as JSON with METRICS_VERSION; a
   different version is stale and re-analysed from the recording.  Times are
   Unix seconds, UTC.  LMU's files are only ever read through a private copy
   (DuckDbRecording::open_copy).
   A stint is analysed with its vehicle's wheelbase: liveries maps the whole
   CarName to its LMU vehicle, from the game's car list (lmu::vehicles) or
   picked by the driver for a livery the list lacks.  A stint analysed under
   another vehicle than its livery's is stale like one of another
   METRICS_VERSION.
   plan_for assembles the planner's input for a stint from the store.  A
   stint without a flying lap is asked about: unless the driver said it was
   fine, the proposal is built from the latest earlier stint of the car and
   layout with one, and does not repeat the short stint's moves.
   Written setups carry their role (a working stepping stone or a final
   export) and the content hash of the bytes written.  Only working files are
   ever pruned, and only while their bytes still match that hash: a file
   edited in the garage, or written before hashes were kept, is reported and
   left unless the driver forces it.  A working file already gone is marked
   pruned.  */

pub mod watch;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ::duckdb::{params, Connection, OptionalExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chassis::CarClass;
use crate::lmu::builds::{BuildHistory, GameBuild};
use crate::lmu::vehicles::Vehicle;
use crate::lmu::writer::Written;
use crate::metrics::balance::CellStats;
use crate::metrics::laps::Lap;
use crate::metrics::{analyse_stint, StintMetrics, METRICS_VERSION};
use crate::opt::dampers::DamperStint;
use crate::opt::solve::{AeroTrim, DriverFlags, SearchProgress, SearchStage, Toggles};
use crate::opt::target::Sliders;
use crate::opt::{plan_balance_only, plan_with_progress, PlanInput, Proposal};
use crate::physics::calibration::model_for_car;
use crate::setup::{fnv1a64_hex, CarSetup};
use crate::telemetry::duckdb::DuckDbRecording;
use crate::telemetry::{SessionMeta, TelemetryError, TelemetrySource};

pub const STORE_FILE: &str = "pitwall.duckdb";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("store: {0}")]
    Db(#[from] ::duckdb::Error),
    #[error("store: {0}")]
    Json(#[from] serde_json::Error),
    #[error("store: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Telemetry(#[from] TelemetryError),
}

const SCHEMA: &str = "
create sequence if not exists recording_id;
create table if not exists recordings (
    id              integer not null,   -- from recording_id, reused on re-import
    file_name       varchar primary key,
    file_size       bigint not null,
    file_mtime      bigint not null,
    recorded_at     bigint,
    track           varchar not null,
    layout          varchar not null,
    car_name        varchar not null,
    car_class       varchar not null,
    session_type    varchar not null,
    signature       varchar not null,
    setup           varchar not null,   -- CarSetup JSON
    metrics_version integer not null,
    metrics         varchar,            -- StintMetrics JSON; null when unusable
    error           varchar,            -- why it is unusable
    imported_at     bigint not null,
    vehicle         varchar,            -- LMU vehicle folder the metrics were analysed with
    livery          varchar             -- whole CarName
);
alter table recordings add column if not exists vehicle varchar;
alter table recordings add column if not exists livery varchar;
create table if not exists liveries (
    livery          varchar primary key,
    vehicle         varchar not null,   -- LMU vehicle folder
    name            varchar not null,   -- model name
    class           varchar not null
);
create table if not exists game_builds (
    id              varchar primary key,
    installed_at    bigint not null
);
create table if not exists ratings (
    file_name       varchar primary key,
    note            varchar,
    lockups         boolean not null,
    undrivable      boolean,            -- null: not answered
    kerbs_unstable  boolean not null,
    aero_trim       varchar not null,   -- AeroTrim JSON
    rated_at        bigint not null
);
create table if not exists sliders (
    file_name       varchar primary key,
    front           double not null,
    rear            double not null,
    fast            double not null
);
create table if not exists locks (
    signature       varchar not null,
    layout          varchar not null,
    key             varchar not null,
    primary key (signature, layout, key)
);
create sequence if not exists fingerprint_id;
create table if not exists fingerprints (
    id              integer primary key default nextval('fingerprint_id'),
    signature       varchar not null,
    car_name        varchar not null,
    layout          varchar not null,
    file_name       varchar not null,
    cells           varchar not null,   -- off-kerb CellStats JSON as measured when locked
    locked_at       bigint not null,
    active          boolean not null
);
create sequence if not exists proposal_id;
create table if not exists proposals (
    id              integer primary key default nextval('proposal_id'),
    file_name       varchar not null,   -- the stint it was built from
    signature       varchar not null,
    layout          varchar not null,
    path            varchar not null,
    changes         varchar not null,   -- [(key, from, to)] JSON
    setup           varchar not null,   -- the written CarSetup JSON
    written_at      bigint not null,
    role            varchar default 'working',  -- SetupRole
    variant         varchar,            -- Trim label for final exports
    bytes_hash      varchar,            -- fnv1a64_hex of the bytes written
    pruned_at       bigint              -- when the file was deleted or found gone
);
alter table proposals add column if not exists role varchar default 'working';
alter table proposals add column if not exists variant varchar;
alter table proposals add column if not exists bytes_hash varchar;
alter table proposals add column if not exists pruned_at bigint;
create table if not exists track_maps (
    layout          varchar primary key,
    file_name       varchar not null,
    data            varchar not null    -- screens::trackmap::TrackMap JSON
);
create table if not exists settings (
    key             varchar primary key,
    value           varchar not null    -- JSON
);
";

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME")).map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("autosetup").join(STORE_FILE)
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

// One recording as stored: what it is and, when usable, its metrics.
#[derive(Debug, Clone)]
pub struct StoredStint {
    // 0 until stored.
    pub id: i64,
    pub file_name: String,
    pub file_size: u64,
    pub file_mtime: i64,
    pub meta: SessionMeta,
    pub signature: String,
    // LMU vehicle folder the metrics were analysed with; None: class wheelbase.
    pub vehicle: Option<String>,
    // Err: why the recording can't be used.
    pub metrics: Result<StintMetrics, String>,
}

impl StoredStint {
    pub fn class(&self) -> CarClass {
        CarClass::parse(&self.meta.car_class)
    }

    pub fn usable(&self) -> Option<&StintMetrics> {
        self.metrics.as_ref().ok()
    }
}

/* Reads and analyses one recording from a private copy; the slow part of an
   import, done without the store.  Err only for a recording that may still
   be readable later (locked by LMU, gone, unreadable file system); a
   recording that reads but can't be analysed comes back unusable.
   `liveries`: Store::liveries.  */
pub fn analyse_file(path: &Path, liveries: &HashMap<String, Vehicle>) -> Result<StoredStint, StoreError> {
    let stat = std::fs::metadata(path)?;
    let file_mtime = stat.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let unusable = |meta: SessionMeta, why: String| StoredStint {
        id: 0,
        file_name: file_name.clone(),
        file_size: stat.len(),
        file_mtime,
        signature: meta.setup.signature(),
        vehicle: None,
        meta,
        metrics: Err(why),
    };
    let rec = match DuckDbRecording::open_copy(path) {
        Ok(r) => r,
        Err(e @ TelemetryError::Busy(_)) => return Err(e.into()),
        Err(e) => return Ok(unusable(empty_meta(), e.to_string())),
    };
    let meta = match rec.metadata() {
        Ok(m) => m,
        Err(e) => return Ok(unusable(empty_meta(), e.to_string())),
    };
    let vehicle = liveries.get(&meta.livery).map(|v| v.folder.clone());
    let metrics = analyse_stint(&rec, vehicle.as_deref()).map_err(|e| e.to_string());
    Ok(StoredStint { id: 0, file_name, file_size: stat.len(), file_mtime, signature: meta.setup.signature(), vehicle, meta, metrics })
}

fn empty_meta() -> SessionMeta {
    SessionMeta {
        track: String::new(),
        layout: String::new(),
        car_name: String::new(),
        livery: String::new(),
        car_class: String::new(),
        session_type: String::new(),
        recorded_at: None,
        setup: CarSetup::default(),
    }
}

// What the driver said about a stint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rating {
    pub note: Option<String>,
    pub lockups: bool,
    // About a stint without a flying lap: Some(true) couldn't drive it, Some(false) it was fine.
    pub undrivable: Option<bool>,
    pub kerbs_unstable: bool,
    pub aero_trim: AeroTrim,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fingerprint {
    pub id: i64,
    pub signature: String,
    pub car_name: String,
    pub layout: String,
    pub file_name: String,
    pub cells: Vec<CellStats>,
    pub locked_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenSetup {
    pub id: i64,
    pub file_name: String,
    pub path: PathBuf,
    pub changes: Vec<(String, i32, i32)>,
    pub setup_json: String,
    pub written_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupRole {
    // A stepping stone written between stints.
    Working,
    // An exported setup to keep.
    Final,
}

impl SetupRole {
    const fn key(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Final => "final",
        }
    }
}

// A working setup that may be deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PruneCandidate {
    pub id: i64,
    pub path: PathBuf,
    pub written_at: i64,
    // Its bytes differ from what was written (edited in the garage), or no hash was kept.
    pub modified_in_garage: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PruneReport {
    pub pruned: Vec<PathBuf>,
    // Modified since written and not forced.
    pub skipped: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub base: StoredStint,
    // A short stint the proposal steps back from.
    pub undone: Option<StoredStint>,
    pub proposal: Proposal,
}

// Per-stint session metadata and laps, without deserializing full metrics or setup.
#[derive(Debug, Clone)]
pub struct StintLaps {
    pub id: i64,
    pub file_mtime: i64,
    pub recorded_at: Option<i64>,
    pub track: String,
    pub layout: String,
    pub car_name: String,
    pub livery: String,
    pub car_class: String,
    pub laps: Vec<Lap>,
}

#[derive(Deserialize)]
struct LapsOnly {
    laps: Vec<Lap>,
}

const STINT_COLUMNS: &str =
    "id, file_name, file_size, file_mtime, recorded_at, track, layout, car_name, car_class, session_type, signature, setup, metrics, error, vehicle, livery";

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    // -- stints --------------------------------------------------------------

    // Every stored recording's size by file name, usable or not.
    pub fn imported(&self) -> Result<HashMap<String, u64>, StoreError> {
        let mut stmt = self.conn.prepare("select file_name, file_size from recordings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Inserts or replaces the stint by file name, keeping its id; returns the id.
    pub fn save(&self, s: &StoredStint) -> Result<i64, StoreError> {
        let (metrics, error) = match &s.metrics {
            Ok(m) => (Some(serde_json::to_string(m)?), None),
            Err(e) => (None, Some(e.as_str())),
        };
        let id: i64 = match self.conn.query_row("select id from recordings where file_name = ?", [&s.file_name], |r| r.get(0)).optional()? {
            Some(id) => id,
            None => self.conn.query_row("select nextval('recording_id')", [], |r| r.get(0))?,
        };
        self.conn.execute(
            &format!("insert or replace into recordings ({STINT_COLUMNS}, metrics_version, imported_at) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                id,
                s.file_name,
                s.file_size as i64,
                s.file_mtime,
                s.meta.recorded_at,
                s.meta.track,
                s.meta.layout,
                s.meta.car_name,
                s.meta.car_class,
                s.meta.session_type,
                s.signature,
                serde_json::to_string(&s.meta.setup)?,
                metrics,
                error,
                s.vehicle,
                s.meta.livery,
                METRICS_VERSION,
                now(),
            ],
        )?;
        Ok(id)
    }

    pub fn import(&self, path: &Path) -> Result<StoredStint, StoreError> {
        let mut s = analyse_file(path, &self.liveries()?)?;
        s.id = self.save(&s)?;
        Ok(s)
    }

    pub fn stint(&self, file_name: &str) -> Result<Option<StoredStint>, StoreError> {
        self.query_stints("where file_name = ?", &[file_name]).map(|v| v.into_iter().next())
    }

    pub fn stint_by_id(&self, id: i64) -> Result<Option<StoredStint>, StoreError> {
        self.query_stints("where id = cast(? as bigint)", &[&id.to_string()]).map(|v| v.into_iter().next())
    }

    // Usable stints of one car model and layout, oldest first.
    pub fn stints_of(&self, signature: &str, layout: &str) -> Result<Vec<StoredStint>, StoreError> {
        self.query_stints("where metrics is not null and signature = ? and layout = ?", &[signature, layout])
    }

    // Usable stints of one car name and layout, oldest first.
    pub fn stints_by_context(&self, car_name: &str, layout: &str) -> Result<Vec<StoredStint>, StoreError> {
        self.query_stints("where metrics is not null and car_name = ? and layout = ?", &[car_name, layout])
    }

    // Usable stints of one layout, oldest first.
    pub fn stints_for_layout(&self, layout: &str) -> Result<Vec<StoredStint>, StoreError> {
        self.query_stints("where metrics is not null and layout = ?", &[layout])
    }

    // Recorded setups of one car model, without loading or parsing metrics.
    pub fn setups_of(&self, signature: &str) -> Result<Vec<CarSetup>, StoreError> {
        let mut stmt = self.conn.prepare("select setup from recordings where metrics is not null and signature = ?")?;
        let rows = stmt.query_map([signature], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    // Usable stint ids of one car model and layout, oldest first.
    pub fn stint_ids_of(&self, signature: &str, layout: &str) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn.prepare(
            "select id from recordings where metrics is not null and signature = ? and layout = ? order by recorded_at nulls last, file_name",
        )?;
        let rows = stmt.query_map([signature, layout], |r| r.get::<_, i64>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Car class per car signature for usable recordings, without loading JSON columns.
    pub fn signature_classes(&self) -> Result<HashMap<String, String>, StoreError> {
        let mut stmt = self.conn.prepare("select distinct signature, car_class from recordings where metrics is not null")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Session metadata and laps of every usable stint, oldest first.
    pub fn stint_laps(&self) -> Result<Vec<StintLaps>, StoreError> {
        let mut stmt = self.conn.prepare(
            "select id, file_mtime, recorded_at, track, layout, car_name, livery, car_class, metrics
             from recordings where metrics is not null order by recorded_at nulls last, file_name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        rows.map(|row| {
            let (id, file_mtime, recorded_at, track, layout, car_name, livery, car_class, metrics) = row?;
            let LapsOnly { laps } = serde_json::from_str(&metrics)?;
            Ok(StintLaps { id, file_mtime, recorded_at, track, layout, car_name, livery: livery.unwrap_or_default(), car_class, laps })
        })
        .collect()
    }

    // Every usable stint, oldest first.
    pub fn usable_stints(&self) -> Result<Vec<StoredStint>, StoreError> {
        self.query_stints("where metrics is not null", &[])
    }

    // Recordings analysed by another METRICS_VERSION or vehicle than their livery's, newest first.
    pub fn stale(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "select file_name from recordings r left join liveries l on l.livery = r.livery
             where r.metrics_version <> ? or (l.vehicle is not null and r.vehicle is distinct from l.vehicle)
             order by recorded_at desc nulls last, file_name desc",
        )?;
        let rows = stmt.query_map([METRICS_VERSION], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /* Re-analyses every stale recording still in `telemetry_dir` and not
       being written (no log beside it); returns those refreshed.  A gone
       recording keeps its old metrics.  */
    pub fn refresh_stale(&self, telemetry_dir: &Path) -> Result<Vec<String>, StoreError> {
        let mut done = Vec::new();
        for name in self.stale()? {
            let path = telemetry_dir.join(&name);
            if !path.is_file() || crate::telemetry::duckdb::wal_of(&path).exists() {
                continue;
            }
            match self.import(&path) {
                Ok(_) => done.push(name),
                Err(StoreError::Telemetry(TelemetryError::Busy(_))) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }

    fn query_stints(&self, filter: &str, args: &[&str]) -> Result<Vec<StoredStint>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "select {STINT_COLUMNS} from recordings {filter} order by recorded_at nulls last, file_name"
        ))?;
        let rows = stmt.query_map(::duckdb::params_from_iter(args), |r| {
            Ok((
                (r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<i64>>(4)?),
                (r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, String>(7)?, r.get::<_, String>(8)?, r.get::<_, String>(9)?),
                (r.get::<_, String>(10)?, r.get::<_, String>(11)?, r.get::<_, Option<String>>(12)?, r.get::<_, Option<String>>(13)?, r.get::<_, Option<String>>(14)?, r.get::<_, Option<String>>(15)?),
            ))
        })?;
        rows.map(|row| {
            let ((id, file_name, size, file_mtime, recorded_at), (track, layout, car_name, car_class, session_type), (signature, setup, metrics, error, vehicle, livery)) = row?;
            let metrics = match metrics {
                Some(json) => Ok(serde_json::from_str(&json)?),
                None => Err(error.unwrap_or_default()),
            };
            Ok(StoredStint {
                id,
                file_name,
                file_size: size as u64,
                file_mtime,
                meta: SessionMeta {
                    track,
                    layout,
                    car_name,
                    livery: livery.unwrap_or_default(),
                    car_class,
                    session_type,
                    recorded_at,
                    setup: serde_json::from_str(&setup)?,
                },
                signature,
                vehicle,
                metrics,
            })
        })
        .collect()
    }

    // -- liveries ------------------------------------------------------------

    // Whole CarName → its vehicle.
    pub fn liveries(&self) -> Result<HashMap<String, Vehicle>, StoreError> {
        let mut stmt = self.conn.prepare("select livery, vehicle, name, class from liveries")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, Vehicle { folder: r.get(1)?, name: r.get(2)?, class: r.get(3)? })))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /* Stores liveries with their vehicles: the game's list
       (lmu::vehicles::parse_car_list) or one the driver picked.  Returns how
       many are new or moved to another vehicle; their stints turn stale.  */
    pub fn note_liveries(&self, list: &HashMap<String, Vehicle>) -> Result<usize, StoreError> {
        let known = self.liveries()?;
        let changed: Vec<_> = list.iter().filter(|(livery, v)| known.get(*livery) != Some(*v)).collect();
        for (livery, v) in &changed {
            self.conn.execute("insert or replace into liveries values (?, ?, ?, ?)", params![livery, v.folder, v.name, v.class])?;
        }
        Ok(changed.len())
    }

    // Every vehicle a livery maps to, once per folder, by class and name.
    pub fn vehicles(&self) -> Result<Vec<Vehicle>, StoreError> {
        let by_folder: std::collections::BTreeMap<String, Vehicle> = self.liveries()?.into_values().map(|v| (v.folder.clone(), v)).collect();
        let mut v: Vec<Vehicle> = by_folder.into_values().collect();
        v.sort_by(|a, b| (&a.class, &a.name).cmp(&(&b.class, &b.name)));
        Ok(v)
    }

    // -- game builds ---------------------------------------------------------

    pub fn note_build(&self, b: &GameBuild) -> Result<(), StoreError> {
        self.conn.execute("insert or ignore into game_builds values (?, ?)", params![b.id, b.installed_at])?;
        Ok(())
    }

    pub fn builds(&self) -> Result<BuildHistory, StoreError> {
        let mut stmt = self.conn.prepare("select id, installed_at from game_builds")?;
        let rows = stmt.query_map([], |r| Ok(GameBuild { id: r.get(0)?, installed_at: r.get(1)? }))?;
        Ok(BuildHistory::new(rows.collect::<Result<Vec<_>, _>>()?))
    }

    // -- what the driver said ------------------------------------------------

    pub fn set_rating(&self, file_name: &str, r: &Rating) -> Result<(), StoreError> {
        self.conn.execute(
            "insert or replace into ratings values (?, ?, ?, ?, ?, ?, ?)",
            params![file_name, r.note, r.lockups, r.undrivable, r.kerbs_unstable, serde_json::to_string(&r.aero_trim)?, now()],
        )?;
        Ok(())
    }

    pub fn rating(&self, file_name: &str) -> Result<Option<Rating>, StoreError> {
        let row = self
            .conn
            .query_row(
                "select note, lockups, undrivable, kerbs_unstable, aero_trim from ratings where file_name = ?",
                [file_name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?)),
            )
            .optional()?;
        row.map(|(note, lockups, undrivable, kerbs_unstable, trim)| {
            Ok(Rating { note, lockups, undrivable, kerbs_unstable, aero_trim: serde_json::from_str(&trim)? })
        })
        .transpose()
    }

    pub fn set_sliders(&self, file_name: &str, s: Sliders) -> Result<(), StoreError> {
        self.conn.execute(
            "insert or replace into sliders values (?, ?, ?, ?)",
            params![file_name, s.front.raw(), s.rear.raw(), s.fast.raw()],
        )?;
        Ok(())
    }

    // Explicit sliders row for a stint, if any.
    fn own_sliders(&self, file_name: &str) -> Result<Option<Sliders>, StoreError> {
        use crate::units::Degrees;
        let row = self
            .conn
            .query_row("select front, rear, fast from sliders where file_name = ?", [file_name], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?))
            })
            .optional()?;
        Ok(row.map(|(f, r, s)| Sliders { front: Degrees::new(f), rear: Degrees::new(r), fast: Degrees::new(s) }))
    }

    // The sliders set on a stint; centred when none are.
    pub fn sliders(&self, file_name: &str) -> Result<Sliders, StoreError> {
        Ok(self.own_sliders(file_name)?.unwrap_or_default())
    }

    // Sliders for a stint, inheriting the latest earlier stint's sliders for
    // the same car and layout when this stint has no explicit row of its own.
    pub fn effective_sliders(&self, stint: &StoredStint) -> Result<Sliders, StoreError> {
        use crate::units::Degrees;
        if let Some(s) = self.own_sliders(&stint.file_name)? {
            return Ok(s);
        }
        let mut stmt = self.conn.prepare(
            "select r.file_name, s.front, s.rear, s.fast
             from recordings r left join sliders s on s.file_name = r.file_name
             where r.metrics is not null and r.signature = ? and r.layout = ?
             order by r.recorded_at nulls last, r.file_name",
        )?;
        let rows: Vec<(String, Option<f64>, Option<f64>, Option<f64>)> = stmt
            .query_map([&stint.signature, &stint.meta.layout], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        let upto = rows.iter().position(|(f, ..)| f == &stint.file_name).unwrap_or(rows.len());
        for (_, f, r, s) in rows[..upto].iter().rev() {
            if let (Some(f), Some(r), Some(s)) = (*f, *r, *s) {
                return Ok(Sliders { front: Degrees::new(f), rear: Degrees::new(r), fast: Degrees::new(s) });
            }
        }
        Ok(Sliders::default())
    }

    // Sliders for a proposal requested on `file_name` whose resolved base stint is `base`.
    pub fn sliders_for(&self, file_name: &str, base: &StoredStint) -> Result<Sliders, StoreError> {
        match self.own_sliders(file_name)? {
            Some(s) => Ok(s),
            None => self.effective_sliders(base),
        }
    }

    // -- locks ---------------------------------------------------------------

    pub fn locks(&self, signature: &str, layout: &str) -> Result<BTreeSet<String>, StoreError> {
        let mut stmt = self.conn.prepare("select key from locks where signature = ? and layout = ?")?;
        let rows = stmt.query_map([signature, layout], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_lock(&self, signature: &str, layout: &str, key: &str, locked: bool) -> Result<(), StoreError> {
        let sql = if locked {
            "insert or ignore into locks values (?, ?, ?)"
        } else {
            "delete from locks where signature = ? and layout = ? and key = ?"
        };
        self.conn.execute(sql, [signature, layout, key])?;
        Ok(())
    }

    // -- fingerprints --------------------------------------------------------

    /* Locks the stint's off-kerb balance as its car model's fingerprint, as
       measured now; any earlier one of the car model is retired.  */
    pub fn lock_fingerprint(&self, stint: &StoredStint) -> Result<Option<i64>, StoreError> {
        let Some(m) = stint.usable() else { return Ok(None) };
        self.conn.execute("update fingerprints set active = false where signature = ?", [&stint.signature])?;
        let id = self.conn.query_row(
            "insert into fingerprints (signature, car_name, layout, file_name, cells, locked_at, active)
             values (?, ?, ?, ?, ?, ?, true) returning id",
            params![stint.signature, stint.meta.car_name, stint.meta.layout, stint.file_name, serde_json::to_string(&m.cells_off_kerb())?, now()],
            |r| r.get::<_, i64>(0),
        )?;
        Ok(Some(id))
    }

    pub fn fingerprint(&self, signature: &str) -> Result<Option<Fingerprint>, StoreError> {
        Ok(self.query_fingerprints("where signature = ? and active order by id desc limit 1", &[signature])?.into_iter().next())
    }

    // Every car model's active fingerprint, newest first.
    pub fn active_fingerprints(&self) -> Result<Vec<Fingerprint>, StoreError> {
        self.query_fingerprints("where active order by id desc", &[])
    }

    fn query_fingerprints(&self, filter: &str, args: &[&str]) -> Result<Vec<Fingerprint>, StoreError> {
        let mut stmt = self.conn.prepare(&format!("select id, signature, car_name, layout, file_name, cells, locked_at from fingerprints {filter}"))?;
        let rows = stmt.query_map(::duckdb::params_from_iter(args), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get::<_, String>(5)?, r.get(6)?))
        })?;
        rows.map(|row| {
            let (id, signature, car_name, layout, file_name, cells, locked_at) = row?;
            Ok(Fingerprint { id, signature, car_name, layout, file_name, cells: serde_json::from_str(&cells)?, locked_at })
        })
        .collect()
    }

    // Retires the car model's fingerprint; false when it had none.
    pub fn forget_fingerprint(&self, signature: &str) -> Result<bool, StoreError> {
        Ok(self.conn.execute("update fingerprints set active = false where signature = ? and active", [signature])? > 0)
    }

    // -- planning ------------------------------------------------------------

    /* (the stint a proposal is built from, the short stint it must not
       repeat) for `stint`, given the car and layout's stints up to it.  */
    fn base_of(&self, stint: StoredStint, earlier: &[StoredStint]) -> Result<(StoredStint, Option<StoredStint>), StoreError> {
        let flying = |s: &StoredStint| s.usable().is_some_and(|m| m.laps.iter().any(|l| l.is_flying()));
        if flying(&stint) || self.rating(&stint.file_name)?.and_then(|r| r.undrivable) == Some(false) {
            return Ok((stint, None));
        }
        Ok(match earlier.iter().rev().find(|s| flying(s)) {
            Some(good) => (good.clone(), Some(stint)),
            None => (stint, None),
        })
    }

    // Resolves (base stint, undone short stint) for `file_name` without running the solver.
    pub fn resolve_base(&self, file_name: &str) -> Result<Option<(StoredStint, Option<StoredStint>)>, StoreError> {
        let Some(stint) = self.stint(file_name)?.filter(|s| s.usable().is_some()) else { return Ok(None) };
        let flying = |s: &StoredStint| s.usable().is_some_and(|m| m.laps.iter().any(|l| l.is_flying()));
        if flying(&stint) || self.rating(&stint.file_name)?.and_then(|r| r.undrivable) == Some(false) {
            return Ok(Some((stint, None)));
        }
        let history = self.stints_of(&stint.signature, &stint.meta.layout)?;
        let upto = history.iter().position(|s| s.file_name == stint.file_name).unwrap_or(history.len());
        Ok(Some(self.base_of(stint, &history[..upto])?))
    }

    /* The proposal for `file_name` with everything the store knows: the
       driver's rating and sliders on that stint, the car and layout's locks
       and damper history, the car model's fingerprint, and its calibration.
       None for an unknown or unusable stint.  */
    pub fn plan_for(&self, file_name: &str, toggles: Toggles) -> Result<Option<Planned>, StoreError> {
        self.plan_with(file_name, toggles, false, &mut |_| {})
    }

    pub fn plan_for_with_progress(
        &self,
        file_name: &str,
        toggles: Toggles,
        on_progress: &mut dyn FnMut(SearchProgress),
    ) -> Result<Option<Planned>, StoreError> {
        self.plan_with(file_name, toggles, false, on_progress)
    }

    /* The Safe trim's plan (opt::pack): the target is the stint as measured
       moved one class feel step toward understeer in every corner phase.  */
    pub fn plan_safe(&self, file_name: &str) -> Result<Option<Planned>, StoreError> {
        self.plan_with(file_name, Toggles::default(), true, &mut |_| {})
    }

    fn plan_with(
        &self,
        file_name: &str,
        toggles: Toggles,
        safe: bool,
        on_progress: &mut dyn FnMut(SearchProgress),
    ) -> Result<Option<Planned>, StoreError> {
        on_progress(SearchProgress { stage: SearchStage::Loading, step: 0, max_steps: 0, candidates: 0, fraction: 0.08 });
        let (base, undone, damper_history) = if safe {
            let Some((base, undone)) = self.resolve_base(file_name)? else { return Ok(None) };
            (base, undone, Vec::new())
        } else {
            let Some(stint) = self.stint(file_name)?.filter(|s| s.usable().is_some()) else { return Ok(None) };
            let history = self.stints_of(&stint.signature, &stint.meta.layout)?;
            let upto = history.iter().position(|s| s.file_name == stint.file_name).unwrap_or(history.len());
            let (base, undone) = self.base_of(stint, &history[..upto])?;
            let until = history.iter().position(|s| s.file_name == base.file_name).map_or(history.len(), |i| i + 1);
            let damper_history: Vec<DamperStint> = history[..until]
                .iter()
                .filter_map(|s| s.usable().map(|m| DamperStint::new(s.meta.setup.clone(), m)))
                .collect();
            (base, undone, damper_history)
        };
        let rating = self.rating(file_name)?.unwrap_or_default();
        let flags = DriverFlags {
            kerbs_unstable: rating.kerbs_unstable,
            lockups: rating.lockups,
            aero_trim: rating.aero_trim,
            undrivable: undone.as_ref().map(|s| s.meta.setup.clone()),
        };
        let fingerprint = if safe { None } else { self.fingerprint(&base.signature)? };
        let m = base.usable().expect("base stints are usable");
        let cells = m.cells_off_kerb();
        let (model, verification) = model_for_car(m.class, &base.signature);
        let (anchor, sliders) = if safe {
            // Front and rear together cover every corner phase with weight 1.
            let step = m.class.feel_step();
            (Some(cells.as_slice()), Sliders { front: step, rear: step, fast: crate::units::Degrees::ZERO })
        } else {
            let sliders = self.sliders_for(file_name, &base)?;
            (fingerprint.as_ref().map(|f| f.cells.as_slice()), sliders)
        };
        let input = PlanInput {
            class: m.class,
            setup: &base.meta.setup,
            cells: &cells,
            summary: &m.summary,
            damper_history: &damper_history,
            fingerprint: anchor,
            sliders,
            flags,
            toggles,
            locks: self.locks(&base.signature, &base.meta.layout)?,
            verification,
        };
        let proposal = if safe { plan_balance_only(&model, &input) } else { plan_with_progress(&model, &input, on_progress) };
        Ok(Some(Planned { base, undone, proposal }))
    }

    // -- written setups ------------------------------------------------------

    pub fn record_written(
        &self,
        stint: &StoredStint,
        written: &Written,
        setup: &CarSetup,
        role: SetupRole,
        variant: Option<&str>,
    ) -> Result<i64, StoreError> {
        Ok(self.conn.query_row(
            "insert into proposals (file_name, signature, layout, path, changes, setup, written_at, role, variant, bytes_hash)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) returning id",
            params![
                stint.file_name,
                stint.signature,
                stint.meta.layout,
                written.path.to_string_lossy(),
                serde_json::to_string(&written.changes)?,
                serde_json::to_string(setup)?,
                now(),
                role.key(),
                variant,
                written.bytes_hash,
            ],
            |r| r.get(0),
        )?)
    }

    // Marks `old_id` superseded after an in-place single-slot overwrite and records the new bytes_hash.
    pub fn replace_working(&self, old_id: i64, stint: &StoredStint, written: &Written, setup: &CarSetup) -> Result<i64, StoreError> {
        self.mark_pruned(old_id)?;
        self.record_written(stint, written, setup, SetupRole::Working, None)
    }

    // Setups written from a stint, oldest first.
    pub fn written_from(&self, file_name: &str) -> Result<Vec<WrittenSetup>, StoreError> {
        let mut stmt = self.conn.prepare("select id, file_name, path, changes, setup, written_at from proposals where file_name = ? order by id")?;
        let rows = stmt.query_map([file_name], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get(4)?, r.get(5)?))
        })?;
        rows.map(|row| {
            let (id, file_name, path, changes, setup_json, written_at) = row?;
            Ok(WrittenSetup { id, file_name, path: PathBuf::from(path), changes: serde_json::from_str(&changes)?, setup_json, written_at })
        })
        .collect()
    }

    /* Unpruned working setups of a car and layout (every one for None),
       oldest first.  One already gone from disk is marked pruned instead.  */
    pub fn prune_candidates(&self, scope: Option<(&str, &str)>) -> Result<Vec<PruneCandidate>, StoreError> {
        let (filter, args): (&str, Vec<&str>) = match scope {
            Some((signature, layout)) => (" and signature = ? and layout = ?", vec![signature, layout]),
            None => ("", Vec::new()),
        };
        let mut stmt = self.conn.prepare(&format!(
            "select id, path, written_at, bytes_hash from proposals where role = 'working' and pruned_at is null{filter} order by id"
        ))?;
        let rows: Vec<(i64, String, i64, Option<String>)> =
            stmt.query_map(::duckdb::params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (id, path, written_at, hash) in rows {
            let path = PathBuf::from(path);
            match std::fs::read(&path) {
                Ok(bytes) => out.push(PruneCandidate { id, written_at, modified_in_garage: hash.as_deref() != Some(&fnv1a64_hex(&bytes)), path }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.mark_pruned(id)?,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /* Deletes the working setups `ids` that still hold the bytes written;
       one modified since is deleted only when also in `force`.  An id that
       is not an unpruned working setup is ignored.  */
    pub fn prune(&self, ids: &[i64], force: &[i64]) -> Result<PruneReport, StoreError> {
        let mut report = PruneReport::default();
        for c in self.prune_candidates(None)?.into_iter().filter(|c| ids.contains(&c.id)) {
            if c.modified_in_garage && !force.contains(&c.id) {
                report.skipped.push(c.path);
                continue;
            }
            std::fs::remove_file(&c.path)?;
            self.mark_pruned(c.id)?;
            report.pruned.push(c.path);
        }
        Ok(report)
    }

    fn mark_pruned(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute("update proposals set pruned_at = ? where id = ?", params![now(), id])?;
        Ok(())
    }

    // -- track maps ----------------------------------------------------------

    pub fn track_map_json(&self, layout: &str) -> Result<Option<String>, StoreError> {
        Ok(self.conn.query_row("select data from track_maps where layout = ?", [layout], |r| r.get(0)).optional()?)
    }

    pub fn put_track_map_json(&self, layout: &str, file_name: &str, json: &str) -> Result<(), StoreError> {
        self.conn.execute("insert or replace into track_maps values (?, ?, ?)", [layout, file_name, json])?;
        Ok(())
    }

    // -- settings ------------------------------------------------------------

    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StoreError> {
        let row = self.conn.query_row("select value from settings where key = ?", [key], |r| r.get::<_, String>(0)).optional()?;
        row.map(|v| serde_json::from_str(&v).map_err(StoreError::from)).transpose()
    }

    pub fn put_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StoreError> {
        self.conn.execute("insert or replace into settings values (?, ?)", params![key, serde_json::to_string(value)?])?;
        Ok(())
    }
}
