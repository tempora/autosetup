/* Home, History and stint-list payloads.
   A session is one sitting with one car at one track: consecutive usable
   stints of the same car name and layout less than SESSION_GAP_S apart
   (end of one to start of the next).  Its id is its first stint's id.  A
   stint starts at its RecordingTime, else its file time minus its length.
   A lap is clean when flying and within CLEAN_SLOW_FACTOR of the stint's
   median flying lap; nothing here detects track-limit excursions, so
   off_track is always false.  */

use serde::Serialize;

use crate::lmu::builds::format_recording_time;
use crate::metrics::laps::Lap;
use crate::metrics::summary::StintSummary;
use crate::metrics::StintMetrics;
use crate::screens::names::{setup_diff, SetupChange};
use crate::store::{Rating, StintLaps, Store, StoreError, StoredStint};

pub const SESSION_GAP_S: i64 = 2 * 3600;
pub const CLEAN_SLOW_FACTOR: f64 = 1.03;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Session {
    pub id: i64,
    // "car name|layout".
    pub context: String,
    pub car_name: String,
    // The first stint's whole CarName (store liveries key).
    pub livery: String,
    pub car_class: String,
    pub track: String,
    pub layout: String,
    pub recorded_at: Option<String>,
    pub stint_ids: Vec<i64>,
    // Flying laps.
    pub laps: usize,
    pub best: Option<f64>,
    pub stints: usize,
    // Vehicle name of the livery, filled in from Store::liveries by the caller.
    pub model: Option<String>,
}

pub fn context_of(s: &StoredStint) -> String {
    format!("{}|{}", s.meta.car_name, s.meta.layout)
}

fn lap_span(laps: &[Lap]) -> f64 {
    match (laps.first(), laps.last()) {
        (Some(a), Some(b)) => (b.end - a.start).raw(),
        _ => 0.0,
    }
}

fn started(s: &StoredStint) -> i64 {
    s.meta.recorded_at.unwrap_or_else(|| s.file_mtime - s.usable().map_or(0.0, |m| lap_span(&m.laps)) as i64)
}

fn flying(laps: &[Lap]) -> impl Iterator<Item = &Lap> {
    laps.iter().filter(|l| l.is_flying())
}

fn best_lap(laps: &[Lap]) -> Option<f64> {
    flying(laps).map(|l| l.time().raw()).min_by(f64::total_cmp)
}

struct SessionRow<'a> {
    id: i64,
    start: i64,
    span_s: i64,
    car_name: &'a str,
    livery: &'a str,
    car_class: &'a str,
    track: &'a str,
    layout: &'a str,
    recorded_at: Option<i64>,
    laps: &'a [Lap],
}

fn build_sessions(mut order: Vec<SessionRow<'_>>) -> Vec<Session> {
    order.sort_by_key(|s| (s.start, s.id));
    let mut out: Vec<(Session, i64)> = Vec::new();
    for s in order {
        let context = format!("{}|{}", s.car_name, s.layout);
        let open = out.iter_mut().rev().find(|(x, _)| x.context == context).filter(|(_, end)| s.start - *end <= SESSION_GAP_S);
        let (cur, end) = match open {
            Some(c) => c,
            None => {
                out.push((
                    Session {
                        id: s.id,
                        context,
                        car_name: s.car_name.to_string(),
                        livery: s.livery.to_string(),
                        car_class: s.car_class.to_string(),
                        track: s.track.to_string(),
                        layout: s.layout.to_string(),
                        recorded_at: s.recorded_at.map(format_recording_time),
                        stint_ids: Vec::new(),
                        laps: 0,
                        best: None,
                        stints: 0,
                        model: None,
                    },
                    s.start,
                ));
                out.last_mut().expect("just pushed")
            }
        };
        cur.stint_ids.push(s.id);
        cur.stints += 1;
        cur.laps += flying(s.laps).count();
        cur.best = [cur.best, best_lap(s.laps)].into_iter().flatten().min_by(f64::total_cmp);
        *end = (*end).max(s.start + s.span_s);
    }
    let mut sessions: Vec<Session> = out.into_iter().map(|(s, _)| s).collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(*s.stint_ids.last().expect("a session has a stint")));
    sessions
}

// Every session, newest first; `stints` are usable stints, oldest first.
pub fn sessions(stints: &[StoredStint]) -> Vec<Session> {
    let rows = stints
        .iter()
        .filter_map(|s| {
            let m = s.usable()?;
            let span_s = lap_span(&m.laps) as i64;
            Some(SessionRow {
                id: s.id,
                start: s.meta.recorded_at.unwrap_or(s.file_mtime - span_s),
                span_s,
                car_name: &s.meta.car_name,
                livery: &s.meta.livery,
                car_class: &s.meta.car_class,
                track: &s.meta.track,
                layout: &s.meta.layout,
                recorded_at: s.meta.recorded_at,
                laps: &m.laps,
            })
        })
        .collect();
    build_sessions(rows)
}

// Every session, newest first, from lightweight lap-only headers.
pub fn sessions_from_laps(stints: &[StintLaps]) -> Vec<Session> {
    let rows = stints
        .iter()
        .map(|s| {
            let span_s = lap_span(&s.laps) as i64;
            SessionRow {
                id: s.id,
                start: s.recorded_at.unwrap_or(s.file_mtime - span_s),
                span_s,
                car_name: &s.car_name,
                livery: &s.livery,
                car_class: &s.car_class,
                track: &s.track,
                layout: &s.layout,
                recorded_at: s.recorded_at,
                laps: &s.laps,
            }
        })
        .collect();
    build_sessions(rows)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LapRow {
    pub seq: usize,
    pub lap: i32,
    pub time: f64,
    pub complete: bool,
    pub in_pits: bool,
    pub clean: bool,
    pub off_track: bool,
}

fn lap_rows_of(laps: &[Lap]) -> Vec<LapRow> {
    let mut times: Vec<f64> = flying(laps).map(|l| l.time().raw()).collect();
    times.sort_by(f64::total_cmp);
    let limit = crate::metrics::stats::median(&times).map_or(0.0, |md| md * CLEAN_SLOW_FACTOR);
    laps.iter()
        .enumerate()
        .map(|(seq, l)| LapRow {
            seq,
            lap: l.number,
            time: l.time().raw(),
            complete: l.complete,
            in_pits: l.in_pits,
            clean: l.is_flying() && l.time().raw() <= limit,
            off_track: false,
        })
        .collect()
}

pub fn lap_rows(m: &StintMetrics) -> Vec<LapRow> {
    lap_rows_of(&m.laps)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StintSummaryRow {
    pub laps: usize,
    pub racing_laps: usize,
    pub clean_laps: usize,
    pub best: Option<f64>,
    pub median: Option<f64>,
    // Standard deviation of clean laps (3 or more).
    pub consistency: Option<f64>,
}

fn summary_row(laps: &[LapRow]) -> StintSummaryRow {
    let clean: Vec<f64> = laps.iter().filter(|l| l.clean).map(|l| l.time).collect();
    let mean = clean.iter().sum::<f64>() / clean.len().max(1) as f64;
    let mut sorted = clean.clone();
    sorted.sort_by(f64::total_cmp);
    StintSummaryRow {
        laps: laps.len(),
        racing_laps: laps.iter().filter(|l| l.complete && !l.in_pits).count(),
        clean_laps: clean.len(),
        best: sorted.first().copied(),
        median: crate::metrics::stats::median(&sorted),
        consistency: (clean.len() >= 3).then(|| (clean.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / (clean.len() - 1) as f64).sqrt()),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StintRow {
    pub id: i64,
    pub file_name: String,
    pub recorded_at: Option<String>,
    pub session_type: String,
    // Saved setup it matches; not learned yet.
    pub setup_name: Option<String>,
    pub laps: Vec<LapRow>,
    pub summary: StintSummaryRow,
    // Per-lap means over flying laps (metrics::summary).
    pub stats: StintSummary,
    pub rating: Option<Rating>,
    // Against the previous stint of the same car and layout.
    pub changes: Vec<SetupChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stints {
    pub context: String,
    pub session: i64,
    pub stints: Vec<StintRow>,
}

// The stints of the session that starts with stint `session_id`, oldest first.
pub fn session_stints(store: &Store, session_id: i64) -> Result<Option<Stints>, StoreError> {
    let Some(anchor) = store.stint_by_id(session_id)?.filter(|s| s.usable().is_some()) else { return Ok(None) };
    let mut context = store.stints_by_context(&anchor.meta.car_name, &anchor.meta.layout)?;
    let Some(session) = sessions(&context).into_iter().find(|s| s.id == session_id) else { return Ok(None) };
    context.sort_by_key(|s| (started(s), s.id));
    let stints = context
        .iter()
        .enumerate()
        .filter(|(_, s)| session.stint_ids.contains(&s.id))
        .map(|(i, s)| {
            let m = s.usable().expect("usable");
            let laps = lap_rows(m);
            Ok(StintRow {
                id: s.id,
                file_name: s.file_name.clone(),
                recorded_at: s.meta.recorded_at.map(format_recording_time),
                session_type: s.meta.session_type.clone(),
                setup_name: None,
                summary: summary_row(&laps),
                stats: m.summary,
                laps,
                rating: store.rating(&s.file_name)?,
                changes: i.checked_sub(1).map_or_else(Vec::new, |p| setup_diff(&context[p].meta.setup, &s.meta.setup)),
            })
        })
        .collect::<Result<_, StoreError>>()?;
    Ok(Some(Stints { context: session.context, session: session.id, stints }))
}

fn build_facts(mut order: Vec<SessionRow<'_>>) -> Vec<String> {
    use std::collections::BTreeMap;
    order.sort_by_key(|s| (s.start, s.id));
    let (mut by_track, mut by_car): (BTreeMap<&str, usize>, BTreeMap<&str, usize>) = Default::default();
    let mut bests: BTreeMap<(&str, &str), Vec<f64>> = BTreeMap::new();
    for s in &order {
        let n = flying(s.laps).count();
        if n == 0 {
            continue;
        }
        *by_track.entry(s.layout).or_default() += n;
        *by_car.entry(s.car_name).or_default() += n;
        if let Some(b) = lap_rows_of(s.laps).iter().filter(|l| l.clean).map(|l| l.time).min_by(f64::total_cmp) {
            bests.entry((s.car_name, s.layout)).or_default().push(b);
        }
    }
    let most = |m: &BTreeMap<&str, usize>| m.iter().max_by_key(|(k, n)| (**n, std::cmp::Reverse(**k))).map(|(k, n)| (k.to_string(), *n));
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut out = Vec::new();
    let Some((track, n)) = most(&by_track) else { return out };
    out.push(format!("You've done {n} laps at {track}."));
    if let Some((car, n)) = most(&by_car).filter(|_| by_car.len() > 1) {
        out.push(format!("Your most driven car is the {car}: {n} laps."));
    }
    let total: usize = by_car.values().sum();
    out.push(format!("{total} laps so far, with {} at {}.", plural(by_car.len(), "car"), plural(by_track.len(), "track")));
    for ((_, layout), b) in &bests {
        let best = b.iter().copied().fold(f64::INFINITY, f64::min);
        if b.len() >= 2 && b[0] - best >= 0.2 {
            out.push(format!("At {layout} your best is {:.1} s quicker than in your first stint there.", b[0] - best));
        }
    }
    out
}

/* Every true sentence the Welcome screen may show about the driver's own
   laps, empty with no flying laps.  The caller picks one.  */
pub fn facts(stints: &[StoredStint]) -> Vec<String> {
    let rows = stints
        .iter()
        .filter_map(|s| {
            let m = s.usable()?;
            let span_s = lap_span(&m.laps) as i64;
            Some(SessionRow {
                id: s.id,
                start: s.meta.recorded_at.unwrap_or(s.file_mtime - span_s),
                span_s,
                car_name: &s.meta.car_name,
                livery: &s.meta.livery,
                car_class: &s.meta.car_class,
                track: &s.meta.track,
                layout: &s.meta.layout,
                recorded_at: s.meta.recorded_at,
                laps: &m.laps,
            })
        })
        .collect();
    build_facts(rows)
}

pub fn facts_from_laps(stints: &[StintLaps]) -> Vec<String> {
    let rows = stints
        .iter()
        .map(|s| {
            let span_s = lap_span(&s.laps) as i64;
            SessionRow {
                id: s.id,
                start: s.recorded_at.unwrap_or(s.file_mtime - span_s),
                span_s,
                car_name: &s.car_name,
                livery: &s.livery,
                car_class: &s.car_class,
                track: &s.track,
                layout: &s.layout,
                recorded_at: s.recorded_at,
                laps: &s.laps,
            }
        })
        .collect();
    build_facts(rows)
}
