/* LMU setup files (.svm): read, match against a recording, write.
   Format: INI-like, usually CRLF, one `Key=<index>//<display value>` line
   per setting under `[SECTION]` headers, with a few header lines
   (VehicleClassSetting, UpgradeSetting, `//VEH=`) before the first section.
   The game ignores `//` comments, so a changed index gets our label or none.

   Files are handled as Latin-1 (one char per byte) so every byte
   round-trips: some community setups hold bytes that are not valid UTF-8.
   A write never replaces an existing file.  */

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::lmu::mapping::{do_not_write, mapping};
use crate::setup::CarSetup;

#[derive(Debug, Error)]
pub enum SvmError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("[{0}] {1} is not in the setup file")]
    MissingKey(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvmEntry {
    pub section: Option<String>,
    pub key: String,
    // Value text before any // comment.
    pub raw: String,
    pub comment: Option<String>,
    pub line: usize,
}

impl SvmEntry {
    pub fn index(&self) -> Option<i32> {
        self.raw.trim().parse().ok()
    }
}

#[derive(Debug, Clone)]
pub struct SvmFile {
    lines: Vec<String>,
    entries: HashMap<(Option<String>, String), SvmEntry>,
    vm: HashMap<String, (i32, Option<String>)>,
    pub path: Option<PathBuf>,
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn split_eol(line: &str) -> (&str, &str) {
    let body = line.trim_end_matches(['\r', '\n']);
    (body, &line[body.len()..])
}

fn parse_section(body: &str) -> Option<&str> {
    let inner = body.trim_end().strip_prefix('[')?.strip_suffix(']')?;
    (!inner.is_empty() && !inner.contains(']')).then_some(inner)
}

// `Key=value` or `Key=value//comment`; a single '/' in the value is not a setting.
fn parse_setting(body: &str) -> Option<(&str, &str, Option<&str>)> {
    let (key, rest) = body.split_once('=')?;
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    match rest.find('/') {
        None => Some((key, rest, None)),
        Some(i) if rest[i..].starts_with("//") => Some((key, &rest[..i], Some(&rest[i + 2..]))),
        Some(_) => None,
    }
}

impl SvmFile {
    pub fn parse(text: &str) -> Self {
        let mut lines = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.find('\n').map_or(rest.len(), |i| i + 1);
            lines.push(rest[..end].to_string());
            rest = &rest[end..];
        }
        let mut f = Self { lines, entries: HashMap::new(), vm: HashMap::new(), path: None };
        f.reindex();
        f
    }

    pub fn read(path: impl AsRef<Path>) -> Result<Self, SvmError> {
        let bytes = std::fs::read(path.as_ref())?;
        let mut f = Self::parse(&latin1(&bytes));
        f.path = Some(path.as_ref().to_path_buf());
        Ok(f)
    }

    fn reindex(&mut self) {
        self.entries.clear();
        self.vm.clear();
        let map = &mapping().svm_to_vm;
        let mut section: Option<String> = None;
        for (i, line) in self.lines.iter().enumerate() {
            let (body, _) = split_eol(line);
            if let Some(s) = parse_section(body) {
                section = Some(s.to_string());
            } else if let Some((key, raw, comment)) = parse_setting(body) {
                let entry = SvmEntry {
                    section: section.clone(),
                    key: key.to_string(),
                    raw: raw.to_string(),
                    comment: comment.map(str::to_string),
                    line: i,
                };
                if let (Some(sec), Some(idx)) = (&entry.section, entry.index()) {
                    if let Some(vm) = map.get(&(sec.clone(), entry.key.clone())) {
                        self.vm.insert(vm.clone(), (idx, entry.comment.clone()));
                    }
                }
                self.entries.insert((section.clone(), key.to_string()), entry);
            }
        }
    }

    pub fn text(&self) -> String {
        self.lines.concat()
    }

    // Latin-1 bytes; any char above U+00FF becomes '?'.
    pub fn bytes(&self) -> Vec<u8> {
        self.text().chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
    }

    pub fn get(&self, section: Option<&str>, key: &str) -> Option<&SvmEntry> {
        self.entries.get(&(section.map(str::to_string), key.to_string()))
    }

    pub fn vehicle_class(&self) -> String {
        self.get(None, "VehicleClassSetting").map(|e| e.raw.trim().trim_matches('"').to_string()).unwrap_or_default()
    }

    // The .VEH the setup was saved for (`//VEH=` header).
    pub fn veh_file(&self) -> String {
        self.lines.iter().find_map(|l| l.strip_prefix("//VEH=")).map(|v| v.trim().to_string()).unwrap_or_default()
    }

    // Index and label of every mapped setting, keyed by telemetry name.
    pub fn vm_values(&self) -> &HashMap<String, (i32, Option<String>)> {
        &self.vm
    }

    pub fn set(&mut self, section: &str, key: &str, index: i32, label: Option<&str>) -> Result<(), SvmError> {
        let e = self
            .get(Some(section), key)
            .ok_or_else(|| SvmError::MissingKey(section.to_string(), key.to_string()))?
            .clone();
        let (_, eol) = split_eol(&self.lines[e.line]);
        let comment = label.map(|l| format!("//{l}")).unwrap_or_default();
        self.lines[e.line] = format!("{key}={index}{comment}{eol}");
        let comment_owned = label.map(str::to_string);
        if let Some(vm) = mapping().svm_to_vm.get(&(section.to_string(), key.to_string())) {
            self.vm.insert(vm.clone(), (index, comment_owned.clone()));
        }
        self.entries.insert(
            (Some(section.to_string()), key.to_string()),
            SvmEntry { raw: index.to_string(), comment: comment_owned, ..e },
        );
        Ok(())
    }

    /* Applies telemetry-keyed indices with optional labels; returns keys with no
       line in this file.  DO_NOT_WRITE keys are skipped silently.  */
    pub fn set_vm<'a>(&mut self, values: impl IntoIterator<Item = (&'a str, i32, Option<&'a str>)>) -> Vec<String> {
        let mut missing = Vec::new();
        for (vm, index, label) in values {
            if do_not_write(vm) {
                continue;
            }
            match mapping().vm_to_svm.get(vm) {
                Some((sec, key)) if self.get(Some(sec), key).is_some() => {
                    let _ = self.set(sec, key, index, label);
                }
                _ => missing.push(vm.to_string()),
            }
        }
        missing
    }

    /* Garage notes: Latin-1 only (arrows and dashes in plain characters,
       anything else '?'), no '"', no newlines, and no '/' (it would start a
       // comment).  */
    pub fn set_notes(&mut self, notes: &str) {
        let Some(e) = self.get(Some("GENERAL"), "Notes").cloned() else { return };
        let safe: String = notes
            .replace('"', "'")
            .replace(['\r', '\n'], " ")
            .replace('→', "->")
            .replace('≈', "~")
            .replace(['−', '–', '—', '·', '/'], "-")
            .chars()
            .map(|c| if u32::from(c) <= 0xFF { c } else { '?' })
            .collect();
        let (_, eol) = split_eol(&self.lines[e.line]);
        self.lines[e.line] = format!("Notes=\"{safe}\"{eol}");
        self.reindex();
    }

    // Writes to `path`; never replaces an existing file.
    pub fn write_new(&self, path: impl AsRef<Path>) -> Result<PathBuf, SvmError> {
        let path = path.as_ref();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
        f.write_all(&self.bytes())?;
        Ok(path.to_path_buf())
    }

    // Overwrites `path` in place; callers must hash-verify ownership first.
    pub fn write_replace(&self, path: impl AsRef<Path>) -> Result<PathBuf, SvmError> {
        let path = path.as_ref();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.bytes())?;
        Ok(path.to_path_buf())
    }
}

/* Share of the setup's adjustable settings whose index and label equal the
   file's.  ~1.0: this very setup; ≥ 0.85: reliably the same car model
   (labels differ between cars at equal indices); below ~0.5: another car or
   a file from an older game version.  */
pub fn match_score(setup: &CarSetup, svm: &SvmFile) -> f64 {
    let values = svm.vm_values();
    let (mut present, mut misses) = (0usize, 0usize);
    for (k, p) in &setup.params {
        if !p.adjustable() || do_not_write(k) {
            continue;
        }
        if let Some((index, label)) = values.get(k) {
            present += 1;
            if *index != p.value || label.as_deref().map(str::trim) != Some(p.text.trim()) {
                misses += 1;
            }
        }
    }
    if present == 0 { 0.0 } else { 1.0 - misses as f64 / present as f64 }
}

// Every saved setup under `<settings>/<track>/*.svm` that parses.
pub fn read_settings(settings_dir: &Path) -> Vec<SvmFile> {
    let Ok(tracks) = std::fs::read_dir(settings_dir) else { return Vec::new() };
    tracks
        .filter_map(Result::ok)
        .filter(|t| t.path().is_dir())
        .flat_map(|t| std::fs::read_dir(t.path()).into_iter().flatten().filter_map(Result::ok))
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svm")))
        .filter_map(|p| SvmFile::read(&p).ok())
        .collect()
}

// The saved setup that best matches `setup`, if any reaches `min_score`.
pub fn best_match<'a>(setup: &CarSetup, saved: &'a [SvmFile], min_score: f64) -> Option<(f64, &'a SvmFile)> {
    best_match_in(setup, saved, min_score, None)
}

// Like `best_match`, breaking score ties in favour of a template already inside `preferred_folder`.
pub fn best_match_in<'a>(
    setup: &CarSetup,
    saved: &'a [SvmFile],
    min_score: f64,
    preferred_folder: Option<&Path>,
) -> Option<(f64, &'a SvmFile)> {
    let in_dir = |f: &SvmFile| preferred_folder.is_some_and(|dir| f.path.as_deref().and_then(Path::parent) == Some(dir));
    saved
        .iter()
        .map(|f| (match_score(setup, f), f))
        .filter(|(s, _)| *s >= min_score)
        .max_by(|(sa, fa), (sb, fb)| sa.total_cmp(sb).then_with(|| in_dir(fa).cmp(&in_dir(fb))))
}

// `<folder>/<name_at(n)>.svm` with the lowest revision n not yet taken.
pub fn next_free_name(folder: &Path, name_at: impl Fn(u32) -> String) -> PathBuf {
    (1..).map(|n| folder.join(format!("{}.svm", name_at(n)))).find(|p| !p.exists()).expect("unbounded")
}
