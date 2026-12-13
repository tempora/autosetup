/* Plain-English "Why?" summary of a Proposal for the Why? popup.
   Four short sections: what the telemetry showed, what changes and why,
   what it should do on track, and any active caveats or extra pace hints.
   Settings read as their garage labels when a labeller knows them
   (lmu::scales), else as clicks.  */

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::chassis::{BalanceCell, CornerPhase, SpeedBand};
use crate::opt::dampers::{DamperChange, DamperPlan};
use crate::opt::rules::Rule;
use crate::opt::solve::{Change, Gate, Outcome};
use crate::opt::space::DimKind;
use crate::opt::target::FeelAxis;
use crate::opt::Proposal;
use crate::units::Degrees;

const NOTABLE_DEG: f64 = 0.05;
const NOTABLE_G: f64 = 0.005;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Why {
    pub headline: String,
    pub observed: Vec<String>,
    pub changes: Vec<String>,
    pub effect: Vec<String>,
    pub notes: Vec<String>,
}

fn band_word(band: SpeedBand) -> &'static str {
    match band {
        SpeedBand::Low => "slow corners",
        SpeedBand::High => "fast corners",
    }
}

fn join_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

fn phase_phrase(phases: &[CornerPhase]) -> String {
    let has = |p: CornerPhase| phases.contains(&p);
    if has(CornerPhase::Entry) && has(CornerPhase::Mid) && has(CornerPhase::Exit) {
        return String::new();
    }
    let mut parts = Vec::new();
    if has(CornerPhase::Braking) {
        parts.push("under braking".to_string());
    }
    match (has(CornerPhase::Entry), has(CornerPhase::Mid)) {
        (true, true) => parts.push("at turn-in and the apex".to_string()),
        (true, false) => parts.push("at turn-in".to_string()),
        (false, true) => parts.push("at the apex".to_string()),
        (false, false) => {}
    }
    if has(CornerPhase::Exit) {
        parts.push("on exit".to_string());
    }
    join_list(&parts)
}

// Collapses a set of balance cells into one natural location phrase.
fn describe_cells(cells: &[BalanceCell]) -> String {
    let phases_in = |band: SpeedBand| -> Vec<CornerPhase> {
        let mut v = Vec::new();
        for p in [CornerPhase::Braking, CornerPhase::Entry, CornerPhase::Mid, CornerPhase::Exit] {
            if cells.iter().any(|c| c.band == band && c.phase == p) {
                v.push(p);
            }
        }
        v
    };
    let low = phases_in(SpeedBand::Low);
    let high = phases_in(SpeedBand::High);
    if !low.is_empty() && low == high {
        let p = phase_phrase(&low);
        return if p.is_empty() { "through most corners".into() } else { p };
    }
    let clause = |phases: &[CornerPhase], band: SpeedBand| -> Option<String> {
        if phases.is_empty() {
            return None;
        }
        let p = phase_phrase(phases);
        Some(if p.is_empty() {
            format!("in {}", band_word(band))
        } else {
            format!("{p} in {}", band_word(band))
        })
    };
    match (clause(&low, SpeedBand::Low), clause(&high, SpeedBand::High)) {
        (Some(a), Some(b)) if a.contains(" and ") || b.contains(" and ") => format!("{a}, and {b}"),
        (Some(a), Some(b)) => format!("{a} and {b}"),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => String::new(),
    }
}

fn slider_requests(p: &Proposal) -> Vec<String> {
    FeelAxis::ALL
        .into_iter()
        .filter_map(|axis| {
            let v = p.target.sliders.get(axis).raw();
            if v.abs() <= 1e-9 {
                return None;
            }
            Some(match (axis, v < 0.0) {
                (FeelAxis::Front, true) => "a pointier front",
                (FeelAxis::Front, false) => "a calmer front",
                (FeelAxis::Rear, true) => "a looser rear",
                (FeelAxis::Rear, false) => "a safer rear",
                (FeelAxis::Fast, true) => "a looser rear in fast corners",
                (FeelAxis::Fast, false) => "a more planted rear in fast corners",
            }
            .to_string())
        })
        .collect()
}

fn balance_word(ua: Degrees) -> &'static str {
    if ua.raw() > NOTABLE_DEG {
        "understeer"
    } else if ua.raw() < -NOTABLE_DEG {
        "oversteer"
    } else {
        "neutral"
    }
}

fn direction(kind: DimKind, up: bool) -> &'static str {
    match (kind, up) {
        (DimKind::RideHeightFront | DimKind::RideHeightRear, true) => "higher",
        (DimKind::RideHeightFront | DimKind::RideHeightRear, false) => "lower",
        // A higher brake-balance index moves bias rearward.
        (DimKind::BrakeBias, true) => "more to the rear",
        (DimKind::BrakeBias, false) => "more to the front",
        (DimKind::DiffPreload | DimKind::DiffPower | DimKind::DiffCoast, true) => "more locking",
        (DimKind::DiffPreload | DimKind::DiffPower | DimKind::DiffCoast, false) => "less locking",
        (DimKind::ToeFront | DimKind::ToeRear, true) => "more toe-in",
        (DimKind::ToeFront | DimKind::ToeRear, false) => "more toe-out",
        (DimKind::FrontWing | DimKind::RearWing, true) => "more",
        (DimKind::FrontWing | DimKind::RearWing, false) => "less",
        (DimKind::TcMap | DimKind::TcCut | DimKind::TcSlip, true) => "more intervention",
        (DimKind::TcMap | DimKind::TcCut | DimKind::TcSlip, false) => "less intervention",
        (_, true) => "stiffer",
        (_, false) => "softer",
    }
}

// "softer front anti-roll bar", "brake bias more to the rear".
fn move_words(kind: DimKind, up: bool) -> String {
    match kind {
        DimKind::BrakeBias | DimKind::TcMap | DimKind::TcCut | DimKind::TcSlip => format!("{} {}", kind.label(), direction(kind, up)),
        DimKind::ToeFront | DimKind::ToeRear => format!("{} ({})", kind.label(), direction(kind, up)),
        DimKind::DiffPreload | DimKind::DiffPower | DimKind::DiffCoast => {
            format!("{} {}", if up { "more" } else { "less" }, kind.label())
        }
        _ => format!("{} {}", direction(kind, up), kind.label()),
    }
}

// A setting's display text at a click: (key, index) → label.
pub type Labeller<'a> = dyn Fn(&str, i32) -> Option<String> + 'a;

fn clicks(label: &Labeller, key: Option<&str>, from: i32, to: i32) -> String {
    let at = |i: i32| key.and_then(|k| label(k, i)).unwrap_or_else(|| i.to_string());
    format!("{} → {}", at(from), at(to))
}

// "stiffer, trims apex understeer in slow corners".
pub fn change_reason(c: &Change) -> String {
    let dir = direction(c.kind, c.to > c.from);
    let Some((cell, dua, dlat)) = c.strongest else {
        return dir.to_string();
    };
    let band = band_word(cell.band);
    if dua.raw() < -NOTABLE_DEG {
        let why = match cell.phase {
            CornerPhase::Entry => format!("sharpens turn-in in {band}"),
            CornerPhase::Mid => format!("trims apex understeer in {band}"),
            CornerPhase::Exit => format!("frees up exit in {band}"),
            CornerPhase::Braking => format!("helps turn-in under braking in {band}"),
        };
        format!("{dir}, {why}")
    } else if dua.raw() > NOTABLE_DEG {
        let why = match cell.phase {
            CornerPhase::Entry => format!("calms turn-in in {band}"),
            CornerPhase::Mid => format!("settles the apex in {band}"),
            CornerPhase::Exit => format!("stabilises exit in {band}"),
            CornerPhase::Braking => format!("steadies braking in {band}"),
        };
        format!("{dir}, {why}")
    } else if dlat.raw() > NOTABLE_G {
        format!("{dir}, adds grip in {band}")
    } else {
        dir.to_string()
    }
}

// "softer, takes the kerbs better".
pub fn damper_reason(dp: &DamperPlan, d: &DamperChange) -> String {
    let why = if dp.exploring {
        "learning kerb and tyre response"
    } else if dp.kerb_change.abs() > dp.contact_change.abs() {
        "takes the kerbs better"
    } else {
        "keeps tyre load steadier"
    };
    format!("{}, {why}", if d.to > d.from { "stiffer" } else { "softer" })
}

pub fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
}

pub fn rule_label(r: Rule) -> &'static str {
    match r {
        Rule::AeroTrim => "Rear wing",
        Rule::TyrePressure => "Tyre pressure",
        Rule::Camber => "Camber",
        Rule::BrakeDucts => "Brake ducts",
        Rule::Regen => "Regen",
        Rule::BrakePressure => "Brake pressure",
        Rule::FrontRideHeightAtMin => "Front ride height",
        Rule::RideHeight => "Ride height",
        Rule::ThirdPackers => "Third packers",
    }
}

fn guard_note(g: Gate) -> &'static str {
    match g {
        Gate::Balance => "Every nearby change pushed the balance away from your target.",
        Gate::Undrivable => "Steered clear of changes from the stint you marked undrivable.",
        Gate::KerbStiffening => "Avoided stiffening springs or anti-roll bars while kerbs are marked unstable.",
        Gate::Countersteer => "Held back more aggressive rotation where you were already catching slides.",
    }
}

pub fn explain(p: &Proposal) -> Why {
    explain_with(p, &|_, _| None)
}

pub fn explain_with(p: &Proposal, label: &Labeller) -> Why {
    let s = &p.solution;
    let dp = &p.dampers;
    let others = p.rules.len() + dp.changes.len();
    let total = s.changes.len() + others;
    let count = |n: usize| format!("{n} change{}", if n == 1 { "" } else { "s" });

    let mut us_cells = Vec::new();
    let mut os_cells = Vec::new();
    let mut slide_cells = Vec::new();
    for pred in &s.base.cells {
        let word = match pred.target {
            Some(t) => {
                let diff = (pred.measured_ua - t.centre).raw();
                if diff.abs() <= t.tolerance.raw() {
                    "on target"
                } else if diff > 0.0 {
                    "understeer"
                } else {
                    "oversteer"
                }
            }
            None => balance_word(pred.measured_ua),
        };
        if word == "understeer" {
            us_cells.push(pred.cell);
        } else if word == "oversteer" {
            os_cells.push(pred.cell);
        }
        if pred.countersteer_s > crate::opt::solve::COUNTERSTEER_S_PER_PASS {
            slide_cells.push(pred.cell);
        }
    }
    let requests = slider_requests(p);

    let mut more_rot = Vec::new();
    let mut more_stab = Vec::new();
    let mut peak_dv = 0.0_f64;
    for after in &s.chosen.cells {
        let dua = (after.predicted_ua - after.measured_ua).raw();
        if dua < -NOTABLE_DEG {
            more_rot.push(after.cell);
        } else if dua > NOTABLE_DEG {
            more_stab.push(after.cell);
        }
        if after.cell.phase != CornerPhase::Braking && after.measured_lat.raw() > 0.0 {
            let dv = after.v_min.to_kmh() * ((after.predicted_lat / after.measured_lat).max(0.0).sqrt() - 1.0);
            if dv > peak_dv {
                peak_dv = dv;
            }
        }
    }

    let headline = match (s.outcome, others) {
        (Outcome::Changed, _) => {
            let goal = if !requests.is_empty() {
                format!("for {}", join_list(&requests))
            } else if !more_rot.is_empty() && more_stab.is_empty() {
                "to trim understeer and find pace".into()
            } else if !more_stab.is_empty() && more_rot.is_empty() {
                "to settle the rear and build confidence".into()
            } else if !more_rot.is_empty() && !more_stab.is_empty() {
                "to tidy up the balance across corner phases".into()
            } else {
                "for extra pace while keeping your balance".into()
            };
            format!("{} {goal}.", count(total))
        }
        (Outcome::AlreadyBest, 0) => "Your setup is already in the sweet spot; nothing nearby looks faster or closer to your target.".into(),
        (Outcome::AllRejected, 0) => "No balance change was possible because every nearby move was blocked.".into(),
        (Outcome::AlreadyBest, n) => format!("Balance looks right already, with {} for tyres, aero, or dampers.", count(n)),
        (Outcome::AllRejected, n) => format!("{} suggested, while every nearby balance move was blocked.", count(n)),
    };

    let mut why = Why { headline, ..Why::default() };

    if !us_cells.is_empty() && !os_cells.is_empty() {
        why.observed.push(format!(
            "The car pushed {} and got loose {}.",
            describe_cells(&us_cells),
            describe_cells(&os_cells)
        ));
    } else if !us_cells.is_empty() {
        why.observed.push(format!("The car pushed {}.", describe_cells(&us_cells)));
    } else if !os_cells.is_empty() {
        why.observed.push(format!("The rear got loose {}.", describe_cells(&os_cells)));
    } else if !s.base.cells.is_empty() {
        why.observed.push("Balance was already on target across the lap.".into());
    }
    if !slide_cells.is_empty() {
        why.observed.push(format!("You had to catch slides {}.", describe_cells(&slide_cells)));
    }
    if !requests.is_empty() {
        why.observed.push(format!("You asked for {}.", join_list(&requests)));
    }

    why.changes = s
        .changes
        .iter()
        .map(|c| format!("{} {} ({})", capitalise(c.kind.label()), clicks(label, c.kind.keys().first().copied(), c.from, c.to), change_reason(c)))
        .chain(p.rules.iter().map(|r| {
            format!("{} {} ({})", rule_label(r.rule), clicks(label, r.keys.first().map(String::as_str), r.from, r.to), r.reason)
        }))
        .chain(dp.changes.iter().map(|d| {
            format!(
                "{} {} ({})",
                capitalise(&d.setting.label()),
                clicks(label, d.keys.first().map(String::as_str), d.from, d.to),
                damper_reason(dp, d)
            )
        }))
        .collect();

    let speed_tail = if peak_dv >= 0.4 {
        format!(", carrying up to +{peak_dv:.1} km/h more corner speed")
    } else {
        String::new()
    };
    if !more_rot.is_empty() && !more_stab.is_empty() {
        why.effect.push(format!(
            "Sharper rotation {} and more stability {}{speed_tail}.",
            describe_cells(&more_rot),
            describe_cells(&more_stab)
        ));
    } else if !more_rot.is_empty() {
        why.effect.push(format!("Less understeer {}{speed_tail}.", describe_cells(&more_rot)));
    } else if !more_stab.is_empty() {
        why.effect.push(format!("More stability {}{speed_tail}.", describe_cells(&more_stab)));
    } else if peak_dv >= 0.4 {
        why.effect.push(format!("Up to +{peak_dv:.1} km/h more corner speed with the same balance."));
    }
    if let Some(dv) = s.chosen.v_max_delta_kmh {
        if dv.abs() >= 0.3 {
            why.effect.push(format!("Top speed: {dv:+.1} km/h on the straights."));
        }
    }
    // Predicted time only: pace also carries the solver's per-move costs.
    let saved = s.chosen.time_saved;
    if saved.abs() >= 5e-4 {
        let word = if saved > 0.0 { "faster" } else { "slower" };
        why.effect.push(format!("Overall: roughly {:.1}% {word} across corners and straights.", 100.0 * saved.abs()));
    }

    let v = p.verification;
    if !v.balance || !v.grip {
        let what = match (v.balance, v.grip) {
            (false, false) => "balance and grip",
            (false, true) => "balance",
            _ => "grip",
        };
        why.notes.push(if v.pairs == 0 {
            "This class isn't calibrated from your stints yet, so treat these moves as a starting point.".into()
        } else {
            format!("Predictions for this car's {what} are still rough from {} stint pairs, so treat them as a guide.", v.pairs)
        });
    }
    for gate in s.rejected.keys().copied() {
        if gate == Gate::Balance && s.outcome != Outcome::AllRejected {
            continue;
        }
        why.notes.push(guard_note(gate).into());
    }
    if !dp.changes.is_empty() && dp.stints < 3 {
        why.notes.push(format!(
            "Damper moves lean on general rules until you have 3 stints here ({} so far).",
            dp.stints
        ));
    }
    if let Some(h) = &s.hint {
        let moves: Vec<String> = h.changes.iter().map(|c| move_words(c.kind, c.to > c.from)).collect();
        let looser: Vec<BalanceCell> = h.leaves_band.iter().filter(|(_, d)| d.raw() < 0.0).map(|(c, _)| *c).collect();
        let lazier: Vec<BalanceCell> = h.leaves_band.iter().filter(|(_, d)| d.raw() >= 0.0).map(|(c, _)| *c).collect();
        let feel = match (!looser.is_empty(), !lazier.is_empty()) {
            (true, true) => format!("looser {} and lazier {}", describe_cells(&looser), describe_cells(&lazier)),
            (true, false) => format!("looser {}", describe_cells(&looser)),
            (false, true) => format!("lazier {}", describe_cells(&lazier)),
            (false, false) => "outside your usual balance".into(),
        };
        why.notes.push(format!(
            "There's roughly {:.1}% more pace available with {}, though the car would feel {feel}.",
            100.0 * h.extra_time,
            join_list(&moves)
        ));
    }
    why
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.headline)?;
        for (title, lines) in [
            ("What the telemetry showed", &self.observed),
            ("What changes", &self.changes),
            ("What it should do", &self.effect),
            ("Notes", &self.notes),
        ] {
            if lines.is_empty() {
                continue;
            }
            writeln!(f, "{title}:")?;
            for l in lines {
                writeln!(f, "  {l}")?;
            }
        }
        Ok(())
    }
}
