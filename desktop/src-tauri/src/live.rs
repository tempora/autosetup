//! Which session is open in LMU, from its local REST API (127.0.0.1:6397).
//!
//! `/rest/watch/standings` lists every car in the session; the player's entry
//! names the car (`vehicleName` "DKR Engineering #3:ELMS26", the part before
//! ':' being the car name recordings use) and `/rest/watch/sessionInfo` the
//! track; `/rest/race/car` lists every installed livery with its vehicle.
//! The endpoints aren't documented, so every field is read defensively. Only GET requests are made; nothing in the game changes.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use pitwall::lmu::vehicles::{parse_car_list, Vehicle, CAR_LIST};
use serde::Serialize;
use serde_json::Value;

const ADDR: ([u8; 4], u16) = ([127, 0, 0, 1], 6397);
const TIMEOUT: Duration = Duration::from_millis(800);
// The car list is ~0.5 MB.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
const CRLF: &[u8] = b"\r\n";

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Car {
    pub vehicle: Option<String>,
    pub track: Option<String>,
    pub session: Option<String>,
    pub in_garage: bool,
    pub laps_completed: Option<f64>,
    pub best_lap: Option<f64>,
}

// "off": the game isn't running; "menu": running without a session on track.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Live {
    pub state: &'static str,
    pub car: Option<Car>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn get(path: &str) -> Option<Value> {
    get_within(path, TIMEOUT)
}

// GET a JSON document from the local API; None on any failure or non-200 reply.
fn get_within(path: &str, timeout: Duration) -> Option<Value> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(ADDR), TIMEOUT).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json\r\nConnection: close\r\n\r\n");
    s.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let split = find(&raw, b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    if !head.starts_with("http/1.1 200") && !head.starts_with("http/1.0 200") {
        return None;
    }
    let body = &raw[split + 4..];
    let body = if head.contains("transfer-encoding: chunked") { dechunk(body)? } else { body.to_vec() };
    serde_json::from_slice(&body).ok()
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = find(b, CRLF)?;
        let size = usize::from_str_radix(std::str::from_utf8(&b[..eol]).ok()?.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(eol + 2..eol + 2 + size)?);
        b = b.get(eol + 4 + size..)?;
    }
}

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite())
}

pub fn parse_player(standings: &Value, session: Option<&Value>) -> Option<Car> {
    let entries = standings.as_array().or_else(|| standings.get("standings").and_then(Value::as_array))?;
    let p = entries.iter().find(|e| e.get("player").and_then(Value::as_bool) == Some(true))?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let vehicle = text(p, "vehicleName").map(|v| v.split(':').next().unwrap_or("").to_string()).filter(|v| !v.is_empty()).or_else(|| {
        let team = text(p, "fullTeamName")?;
        Some(format!("{team} #{}", p.get("carNumber").map(|n| n.to_string().trim_matches('"').to_string()).unwrap_or_default()))
    });
    Some(Car {
        vehicle,
        track: session.and_then(|s| text(s, "trackName")),
        session: session.and_then(|s| text(s, "session")),
        in_garage: p.get("inGarageStall").and_then(Value::as_bool).unwrap_or(false),
        laps_completed: num(p, "lapsCompleted"),
        best_lap: num(p, "bestLapTime").filter(|&t| t > 0.0),
    })
}

// Livery → vehicle of every installed livery; None while the API doesn't answer.
pub fn car_list() -> Option<HashMap<String, Vehicle>> {
    get_within(CAR_LIST, LIST_TIMEOUT).map(|v| parse_car_list(&v)).filter(|m| !m.is_empty())
}

pub fn poll(game_running: bool) -> Live {
    if !game_running {
        return Live { state: "off", car: None };
    }
    match get("/rest/watch/standings") {
        Some(standings) => match parse_player(&standings, get("/rest/watch/sessionInfo").as_ref()) {
            Some(car) => Live { state: "live", car: Some(car) },
            None => Live { state: "menu", car: None },
        },
        None => Live { state: "menu", car: None },
    }
}
