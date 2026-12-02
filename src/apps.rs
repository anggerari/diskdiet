//! Apps you haven't opened in a while, and what deleted apps left behind in
//! `~/Library`. macOS only; nothing here is ever selected for you.
//!
//! Other apps' sandboxes (`~/Library/Containers`, `Group Containers`) are
//! never read: macOS asks for permission when another app looks inside them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::extras::{
    name, newest_mtime, pretty, read_plist, size_of, subdirs, Action, Extra, Group,
};

/// Where apps live.
pub(crate) fn app_dirs(home: &Path) -> Vec<PathBuf> {
    // Tests and demo screenshots point this at made-up apps.
    if let Some(v) = std::env::var_os("DISKDIET_APP_DIRS") {
        return std::env::split_paths(&v).collect();
    }
    vec![PathBuf::from("/Applications"), home.join("Applications")]
}

/// `*.app` bundles in `dirs` and one folder below (e.g. `/Applications/Setapp`).
pub(crate) fn bundles(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in dirs {
        for p in subdirs(d) {
            if p.extension().is_some_and(|e| e == "app") {
                out.push(p);
            } else {
                out.extend(
                    subdirs(&p)
                        .into_iter()
                        .filter(|q| q.extension().is_some_and(|e| e == "app")),
                );
            }
        }
    }
    out
}

fn bundle_id(app: &Path) -> Option<String> {
    read_plist(&app.join("Contents/Info.plist"))?
        .get("CFBundleIdentifier")?
        .as_str()
        .map(String::from)
}

/// "com.vendor.app": three or more dot-separated parts, starting with a short
/// lowercase domain.
pub fn is_bundle_id(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 3
        && (2..=6).contains(&parts[0].len())
        && parts[0].chars().all(|c| c.is_ascii_lowercase())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

/// "com.google" for "com.google.Chrome.helper".
fn vendor(id: &str) -> String {
    id.split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
        .to_lowercase()
}

/// Bundle ids that should never count as leftovers.
fn system_id(id: &str) -> bool {
    let l = id.to_lowercase();
    l.starts_with("com.apple.") || l.starts_with("dev.diskdiet")
}

/// Last time Spotlight saw each app opened. Apps Spotlight knows nothing
/// about get `None`.
fn last_used(apps: &[PathBuf]) -> Vec<Option<SystemTime>> {
    let mut out = vec![None; apps.len()];
    if apps.is_empty() {
        return out;
    }
    let Ok(o) = Command::new("mdls")
        .args(["-raw", "-name", "kMDItemLastUsedDate"])
        .args(apps)
        .output()
    else {
        return out;
    };
    let text = String::from_utf8_lossy(&o.stdout);
    for (i, v) in text.split('\0').enumerate().take(apps.len()) {
        out[i] = parse_md_date(v.trim());
    }
    out
}

/// "2025-03-01 09:30:00 +0000" → time. "(null)" → None.
pub fn parse_md_date(s: &str) -> Option<SystemTime> {
    let (date, rest) = s.split_once(' ')?;
    let time = rest.split_whitespace().next()?;
    let d: Vec<i64> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    let t: Vec<i64> = time.split(':').filter_map(|x| x.parse().ok()).collect();
    if d.len() != 3 || t.len() != 3 {
        return None;
    }
    let days = days_from_civil(d[0], d[1], d[2]);
    let secs = days * 86_400 + t[0] * 3600 + t[1] * 60 + t[2];
    (secs >= 0).then(|| SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64))
}

/// Days since 1970-01-01 for a calendar date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Command lines of running processes.
fn running_args() -> Vec<String> {
    Command::new("ps")
        .args(["-axo", "args="])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// `~/Library` folders where apps keep their files, and how entries there
/// are named.
const SUPPORT: &[(&str, &str)] = &[
    ("Application Support", ""),
    ("Caches", ""),
    ("Preferences", ".plist"),
    ("Saved Application State", ".savedState"),
    ("HTTPStorages", ""),
    ("HTTPStorages", ".binarycookies"),
    ("WebKit", ""),
    ("Logs", ""),
];

/// An app's files in `~/Library`, by bundle id and by app name.
fn support_files(library: &Path, id: &str, app_name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (dir, ext) in SUPPORT {
        let p = library.join(dir).join(format!("{id}{ext}"));
        if p.exists() {
            out.push(p);
        }
    }
    let by_name = library.join("Application Support").join(app_name);
    if !app_name.is_empty() && by_name.is_dir() {
        out.push(by_name);
    }
    out.sort();
    out.dedup();
    out
}

/// Apps not opened for `days`. Apple's own apps, running apps and apps
/// Spotlight has no date for are left out.
pub fn unused(home: &Path, days: u32) -> Vec<Extra> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(days as u64 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let apps = bundles(&app_dirs(home));
    let used = last_used(&apps);
    let running = running_args();
    let library = home.join("Library");
    apps.into_par_iter()
        .zip(used)
        .filter_map(|(app, used)| {
            let used = used?;
            if used >= cutoff {
                return None;
            }
            let id = bundle_id(&app)?;
            if system_id(&id) {
                return None;
            }
            let prefix = format!("{}/", app.display());
            if running.iter().any(|l| l.starts_with(&prefix)) {
                return None;
            }
            let app_name = name(&app).trim_end_matches(".app").to_string();
            let support = support_files(&library, &id, &app_name);
            let mut paths = vec![app.clone()];
            paths.extend(support.iter().cloned());
            let size = paths.iter().map(|p| size_of(p)).sum();
            let mut r = Extra::row(
                Group::App,
                "Unused app",
                app_name,
                if support.is_empty() {
                    pretty(&app, home)
                } else {
                    format!(
                        "{} + {} support folder(s)",
                        pretty(&app, home),
                        support.len()
                    )
                },
                Action::Remove(paths),
            );
            r.size = size;
            r.modified = Some(used);
            r.reveal = Some(app);
            r.warn = Some(format!("not opened in {}+ days", days));
            Some(r)
        })
        .collect()
}

/// Bundle ids of every installed app, including Apple's.
fn installed_ids(home: &Path) -> HashSet<String> {
    let mut dirs = app_dirs(home);
    dirs.push(PathBuf::from("/System/Applications"));
    dirs.push(PathBuf::from("/System/Library/CoreServices"));
    bundles(&dirs)
        .par_iter()
        .filter_map(|a| bundle_id(a))
        .collect()
}

/// Files in `library` named after apps that aren't installed. Anything
/// written to in the last `quiet_days` is skipped: something still uses it.
pub fn leftovers_in(
    library: &Path,
    installed: &HashSet<String>,
    quiet_days: u32,
    home: &Path,
) -> Vec<Extra> {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(quiet_days as u64 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let vendors: HashSet<String> = installed.iter().map(|i| vendor(i)).collect();
    let installed_lower: HashSet<String> = installed.iter().map(|i| i.to_lowercase()).collect();
    let mut by_id: std::collections::BTreeMap<String, Vec<PathBuf>> = Default::default();
    for (dir, ext) in SUPPORT {
        let Ok(rd) = std::fs::read_dir(library.join(dir)) else {
            continue;
        };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let id = if ext.is_empty() {
                n.as_str()
            } else {
                match n.strip_suffix(ext) {
                    Some(id) => id,
                    None => continue,
                }
            };
            if !is_bundle_id(id) || system_id(id) {
                continue;
            }
            let lower = id.to_lowercase();
            if installed_lower.contains(&lower) || vendors.contains(&vendor(id)) {
                continue;
            }
            by_id.entry(id.to_string()).or_default().push(e.path());
        }
    }
    by_id
        .into_iter()
        .filter_map(|(id, mut paths)| {
            paths.sort();
            paths.dedup();
            let newest = paths.iter().filter_map(|p| newest_mtime(p)).max();
            if newest.is_some_and(|t| t >= cutoff) {
                return None;
            }
            let mut r = Extra::row(
                Group::App,
                "Leftovers",
                id,
                format!(
                    "from an app that's no longer installed · {}",
                    paths
                        .iter()
                        .map(|p| pretty(p.parent().unwrap_or(p), home))
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Action::Remove(paths.clone()),
            );
            r.size = paths.iter().map(|p| size_of(p)).sum();
            r.modified = newest;
            r.reveal = paths.first().cloned();
            Some(r)
        })
        .collect()
}

/// Leftovers of deleted apps in `~/Library`.
pub fn leftovers(home: &Path) -> Vec<Extra> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let installed = installed_ids(home);
    // Without a list of apps everything would look deleted; don't guess.
    if installed.len() < 5 {
        return Vec::new();
    }
    leftovers_in(&home.join("Library"), &installed, 30, home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn bundle_ids() {
        assert!(is_bundle_id("com.vendor.app"));
        assert!(is_bundle_id("io.some-co.Tool_2"));
        assert!(!is_bundle_id("Google"));
        assert!(!is_bundle_id("com.vendor"));
        assert!(!is_bundle_id("Some App.app.x"));
        assert!(!is_bundle_id("com..app"));
    }

    #[test]
    fn dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        let t = parse_md_date("2024-02-29 12:00:00 +0000").unwrap();
        let secs = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs, 1_709_208_000);
        assert!(parse_md_date("(null)").is_none());
    }

    #[test]
    fn finds_leftovers_but_not_installed_or_recent() {
        let d = std::env::temp_dir().join(format!("diskdiet-apps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let lib = d.join("Library");
        let old = SystemTime::now() - Duration::from_secs(90 * 86_400);
        let mk = |p: PathBuf, old_file: bool| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, vec![1u8; 5000]).unwrap();
            if old_file {
                let f = fs::File::options().write(true).open(&p).unwrap();
                f.set_modified(old).unwrap();
            }
        };
        mk(lib.join("Caches/com.gone.app/data"), true);
        mk(lib.join("Application Support/com.gone.app/x"), true);
        mk(lib.join("Caches/com.kept.app/data"), true);
        mk(lib.join("Caches/com.kept.helper/data"), true);
        mk(lib.join("Caches/com.busy.app/data"), false);
        mk(lib.join("Caches/com.apple.Safari/data"), true);
        mk(lib.join("Caches/NotAnId/data"), true);
        // Folder times follow their newest file in this test.
        for p in [
            "Caches/com.gone.app",
            "Application Support/com.gone.app",
            "Caches/com.kept.app",
            "Caches/com.kept.helper",
            "Caches/com.apple.Safari",
            "Caches/NotAnId",
        ] {
            let f = fs::File::open(lib.join(p)).unwrap();
            let _ = f.set_modified(old);
        }
        let installed: HashSet<String> = ["com.kept.app".to_string()].into();
        let found = leftovers_in(&lib, &installed, 30, &d);
        let names: Vec<&str> = found.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["com.gone.app"]);
        assert!(!found[0].selected && !found[0].auto);
        match &found[0].action {
            Action::Remove(p) => assert_eq!(p.len(), 2),
            _ => panic!("wrong action"),
        }
        fs::remove_dir_all(d).unwrap();
    }
}
