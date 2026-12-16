/* A proposal as a new .svm the garage can load.
   A recording holds every setting's index but not the .svm header
   (VehicleClassSetting, UpgradeSetting, //VEH=), so a saved setup of the same
   car model (best match_score ≥ MIN_TEMPLATE_SCORE) is the template.  Every
   mapped adjustable setting is then overwritten from the proposed setup, so
   the template's own values only survive where telemetry has no say (tyre
   compound).  Indices are already clamped to minValue ..= maxValue − 1 by
   CarSetup::set_value.  An unchanged setting keeps the recording's label; a
   changed one takes the label its car's scale has seen at the new index,
   and none when it has only been interpolated (the game ignores it).  The
   file goes into the stint's resolved track folder (not the template's
   folder, which may belong to another track where the car has a saved setup),
   under the lowest free revision of its name, and never replaces an existing
   file.  `bytes_hash` is the content hash of what was written, so later
   cleanup can tell a file still as written from one edited in the garage.  */

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::lmu::scales::CarScales;
use crate::lmu::svm::{best_match_in, next_free_name, SvmError, SvmFile};
use crate::lmu::templates::{file_safe, render};
use crate::setup::{fnv1a64_hex, CarSetup};

pub const MIN_TEMPLATE_SCORE: f64 = 0.5;

#[derive(Debug, Error)]
pub enum WriteError {
    #[error("Save a setup of this car in the garage before driving: no saved setup matches it")]
    NoTemplate,
    #[error("No LMU setup folder found for {0}; load the track in the garage once first")]
    NoTrackFolder(String),
    #[error(transparent)]
    Svm(#[from] SvmError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    pub template: Option<PathBuf>,
    // (key, from, to) for every setting that differs from the stint as driven.
    pub changes: Vec<(String, i32, i32)>,
    // Proposed settings the template has no line for.
    pub missing: Vec<String>,
    pub bytes_hash: String,
}

// The template with `proposed`'s values and the garage notes applied.
pub fn compose(
    template: &SvmFile,
    driven: &CarSetup,
    proposed: &CarSetup,
    scales: &CarScales,
    notes: &str,
) -> (SvmFile, Vec<(String, i32, i32)>, Vec<String>) {
    let mut out = template.clone();
    let rows: Vec<(&str, i32, Option<&str>, i32)> = proposed
        .params
        .iter()
        .filter(|(_, p)| p.adjustable())
        .map(|(k, p)| {
            let before = driven.params.get(k).map_or(p.value, |d| d.value);
            let label = if before == p.value { Some(p.text.as_str()) } else { scales.exact(k, p.value) }.filter(|t| !t.is_empty());
            (k.as_str(), p.value, label, before)
        })
        .collect();
    let missing = out.set_vm(rows.iter().map(|&(k, v, l, _)| (k, v, l)));
    out.set_notes(notes);
    let changes = rows.iter().filter(|r| r.1 != r.3).map(|&(k, v, _, b)| (k.to_string(), b, v)).collect();
    (out, changes, missing)
}

// The file name of revision `n`: `{n}` takes it, or a template without one gets " n" from the second on.
pub fn revision_name(name: &str, fields: &HashMap<&str, String>, n: u32) -> String {
    let mut f = fields.clone();
    f.insert("n", n.to_string());
    let base = render(name, &f);
    file_safe(&if n > 1 && !name.contains("{n}") { format!("{base} {n}") } else { base })
}

// Single-working-slot revision name: omits `{n}` on the first try so the slot is unnumbered, falling back to `n` on collision.
pub fn slot_name(name: &str, fields: &HashMap<&str, String>, n: u32) -> String {
    let mut f = fields.clone();
    f.insert("n", if n == 1 { String::new() } else { n.to_string() });
    let base = render(name, &f);
    file_safe(&if n > 1 && !name.contains("{n}") { format!("{base} {n}") } else { base })
}

/* Writes `proposed` into `folder` using the best-matching saved setup as
   template, under the first free revision of `name` (revision_name).  */
pub fn write_proposal(
    saved: &[SvmFile],
    driven: &CarSetup,
    proposed: &CarSetup,
    scales: &CarScales,
    folder: &Path,
    name: &str,
    fields: &HashMap<&str, String>,
    notes: &str,
) -> Result<Written, WriteError> {
    write_proposal_named(saved, driven, proposed, scales, folder, |n| revision_name(name, fields, n), notes)
}

/* Writes `proposed` into `folder` using the best-matching saved setup as
   template and `make_name(n)` to pick the first free file name.  */
pub fn write_proposal_named(
    saved: &[SvmFile],
    driven: &CarSetup,
    proposed: &CarSetup,
    scales: &CarScales,
    folder: &Path,
    make_name: impl Fn(u32) -> String,
    notes: &str,
) -> Result<Written, WriteError> {
    let (_, template) = best_match_in(driven, saved, MIN_TEMPLATE_SCORE, Some(folder)).ok_or(WriteError::NoTemplate)?;
    let (svm, changes, missing) = compose(template, driven, proposed, scales, notes);
    let path = next_free_name(folder, make_name);
    let path = svm.write_new(&path)?;
    Ok(Written { path, template: template.path.clone(), changes, missing, bytes_hash: fnv1a64_hex(&svm.bytes()) })
}

/* Overwrites `target` in place with `proposed`; caller must verify `target`
   still matches pitwall's recorded bytes_hash.  */
pub fn write_proposal_replace(
    saved: &[SvmFile],
    driven: &CarSetup,
    proposed: &CarSetup,
    scales: &CarScales,
    target: &Path,
    notes: &str,
) -> Result<Written, WriteError> {
    let (_, template) = best_match_in(driven, saved, MIN_TEMPLATE_SCORE, target.parent()).ok_or(WriteError::NoTemplate)?;
    let (svm, changes, missing) = compose(template, driven, proposed, scales, notes);
    let path = svm.write_replace(target)?;
    Ok(Written { path, template: template.path.clone(), changes, missing, bytes_hash: fnv1a64_hex(&svm.bytes()) })
}
