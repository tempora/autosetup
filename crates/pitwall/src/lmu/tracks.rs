/* Telemetry TrackName / TrackLayout to the Settings folder the garage reads
   setups from.  Folder names come from the track's own data, not from
   TrackName ('Circuit de la Sarthe' → 'Lemans', 'Lusail International
   Circuit' → 'Qatar', WEC Silverstone → 'Silverstonewec').  Names compare
   normalised (accents folded, ASCII letters and digits only, lower case):
   exact match, then layout/track alias (every fragment present), then the
   longest folder name that prefixes the track name.  */

use std::path::{Path, PathBuf};

// Required normalised fragments → normalised folder name. More specific layouts first.
const ALIASES: &[(&[&str], &str)] = &[
    (&["silverstone", "wec"], "silverstonewec"),
    (&["silverstone", "international"], "silverstoneinternational"),
    (&["silverstone", "national"], "silverstonenational"),
    (&["spa", "endurance"], "spaendce"),
    (&["watkinsglen", "short"], "watkinsglenshort"),
    (&["watkinsglen"], "watkinsgleninternational"),
    (&["indianapolis"], "indianapolisroadcourse"),
    (&["sarthe"], "lemans"),
    (&["lemans"], "lemans"),
    (&["lusail"], "qatar"),
    (&["josecarlospace"], "interlagos"),
    (&["enzoedinoferrari"], "imola"),
    (&["algarve"], "portimao"),
    (&["catalunya"], "circuitdebarcelona"),
    (&["barcelona"], "circuitdebarcelona"),
    (&["paulricard"], "paulricard"),
    (&["circuitoftheamericas"], "circuitoftheamericas"),
    (&["spafrancorchamps"], "spa"),
    (&["longbeach"], "longbeach"),
    (&["monza"], "monza"),
    (&["lagunaseca"], "lagunaseca"),
    (&["roadatlanta"], "roadatlanta"),
    (&["daytona"], "daytonarc"),
];

pub fn normalise(s: &str) -> String {
    s.chars().map(fold_accent).filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

const fn fold_accent(c: char) -> char {
    match c {
        'à'..='å' | 'À'..='Å' => 'a',
        'ç' | 'Ç' => 'c',
        'è'..='ë' | 'È'..='Ë' => 'e',
        'ì'..='ï' | 'Ì'..='Ï' => 'i',
        'ñ' | 'Ñ' => 'n',
        'ò'..='ö' | 'ø' | 'Ò'..='Ö' | 'Ø' => 'o',
        'ù'..='ü' | 'Ù'..='Ü' => 'u',
        'ý' | 'ÿ' | 'Ý' => 'y',
        _ => c,
    }
}

fn match_normalised<'a>(name: &str, folders: &[(String, &'a str)]) -> Option<&'a str> {
    if name.is_empty() {
        return None;
    }
    let find = |norm: &str| folders.iter().find(|(n, _)| n == norm).map(|&(_, f)| f);
    find(name)
        .or_else(|| ALIASES.iter().filter(|(frags, _)| frags.iter().all(|f| name.contains(f))).find_map(|(_, folder)| find(folder)))
        .or_else(|| folders.iter().filter(|(n, _)| name.starts_with(n.as_str())).max_by_key(|(n, _)| n.len()).map(|&(_, f)| f))
}

pub fn guess_folder<'a>(track: &str, folders: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let folders: Vec<(String, &str)> = folders.into_iter().map(|f| (normalise(f), f)).filter(|(n, _)| !n.is_empty()).collect();
    match_normalised(&normalise(track), &folders)
}

// Resolves a stint's Settings folder, preferring its layout when that picks a more specific folder.
pub fn resolve_folder<'a>(track: &str, layout: &str, folders: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let folders: Vec<(String, &str)> = folders.into_iter().map(|f| (normalise(f), f)).filter(|(n, _)| !n.is_empty()).collect();
    match_normalised(&normalise(layout), &folders).or_else(|| match_normalised(&normalise(track), &folders))
}

fn subdirs(settings_dir: &Path) -> Option<Vec<String>> {
    Some(
        std::fs::read_dir(settings_dir)
            .ok()?
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect(),
    )
}

pub fn guess_folder_in(track: &str, settings_dir: &Path) -> Option<PathBuf> {
    let names = subdirs(settings_dir)?;
    guess_folder(track, names.iter().map(String::as_str)).map(|f| settings_dir.join(f))
}

pub fn resolve_folder_in(track: &str, layout: &str, settings_dir: &Path) -> Option<PathBuf> {
    let names = subdirs(settings_dir)?;
    resolve_folder(track, layout, names.iter().map(String::as_str)).map(|f| settings_dir.join(f))
}
