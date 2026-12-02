//! Old files you made or downloaded once: installers whose app is already
//! installed, and old screenshots and screen recordings.
//!
//! Both read Downloads and Desktop, which macOS protects, so both are opt-in
//! (`--installers`, `--screenshots`) and never used by `clean --yes` or the
//! background service. Nothing is selected for you; picked files go to the Trash.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::extras::{files, mtime, name, pretty, size_of, Action, Extra, Group};
use crate::util::{date_string, expand_tilde};

const TRASH_NOTE: &str = "goes to the Trash";

// ───────────────────────────── installers ─────────────────────────────

const INSTALLER_EXT: &[&str] = &["dmg", "pkg", "zip", "xip"];

/// Words in installer names that aren't part of the app's name.
const JUNK: &[&str] = &[
    "mac",
    "macos",
    "osx",
    "darwin",
    "arm64",
    "aarch64",
    "x64",
    "x86",
    "intel",
    "universal",
    "apple",
    "silicon",
    "installer",
    "install",
    "setup",
    "latest",
    "release",
    "stable",
    "beta",
    "signed",
    "full",
];

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The app name an installer file is for: "Slack-4.39.95-macOS.dmg" → "slack",
/// "Google Chrome.dmg" → "googlechrome". None for a name with no words.
pub fn installer_key(file: &str) -> Option<String> {
    let (stem, ext) = file.rsplit_once('.')?;
    if !INSTALLER_EXT.contains(&ext.to_ascii_lowercase().as_str()) {
        return None;
    }
    let mut key = String::new();
    for t in stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
    {
        let low = t.to_lowercase();
        if t.chars().any(|c| c.is_ascii_digit()) || JUNK.contains(&low.as_str()) {
            break;
        }
        key.push_str(&low);
    }
    (key.len() >= 2).then_some(key)
}

/// Installers in Downloads whose app is installed.
pub fn installers(home: &Path) -> Vec<Extra> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let apps: Vec<(String, String)> = crate::apps::bundles(&crate::apps::app_dirs(home))
        .iter()
        .map(|a| {
            let n = name(a).trim_end_matches(".app").to_string();
            (squash(&n), n)
        })
        .collect();
    let mut out = Vec::new();
    for f in files(&home.join("Downloads")) {
        let Some(key) = installer_key(&name(&f)) else {
            continue;
        };
        let Some((_, app)) = apps.iter().find(|(k, _)| *k == key) else {
            continue;
        };
        let mut r = Extra::row(
            Group::Files,
            "Installer",
            name(&f),
            format!(
                "{} · {app} is installed",
                pretty(f.parent().unwrap_or(&f), home)
            ),
            Action::Trash(vec![f.clone()]),
        );
        r.size = size_of(&f);
        r.modified = mtime(&f);
        r.reveal = Some(f);
        r.warn = Some(TRASH_NOTE.into());
        out.push(r);
    }
    out
}

// ───────────────────────────── screenshots ─────────────────────────────

/// How macOS (in many languages) and GNOME name screenshots and recordings.
const SHOT_PREFIXES: &[&str] = &[
    "screenshot",
    "screen shot",
    "screen recording",
    "bildschirmfoto",
    "bildschirmaufnahme",
    "capture d’écran",
    "capture d'écran",
    "enregistrement de l’écran",
    "schermata",
    "registrazione schermo",
    "captura de pantalla",
    "grabación de pantalla",
    "captura de ecrã",
    "captura de tela",
    "gravação de tela",
    "schermafbeelding",
    "schermopname",
    "skärmavbild",
    "skärminspelning",
    "skjermbilde",
    "skærmbillede",
    "näyttökuva",
    "zrzut ekranu",
    "snímek obrazovky",
    "képernyőfotó",
    "ekran resmi",
    "снимок экрана",
    "запись экрана",
    "знімок екрана",
    "スクリーンショット",
    "画面収録",
    "截屏",
    "截图",
    "螢幕截圖",
    "录屏",
    "스크린샷",
    "화면 기록",
    "ภาพหน้าจอ",
    "ảnh màn hình",
    "צילום מסך",
    "لقطة شاشة",
];

const SHOT_EXT: &[&str] = &["png", "jpg", "jpeg", "heic", "tiff", "mov", "mp4"];

pub fn is_screenshot_name(file: &str) -> bool {
    let low = file.to_lowercase();
    let ext_ok = low
        .rsplit_once('.')
        .is_some_and(|(_, e)| SHOT_EXT.contains(&e));
    ext_ok && SHOT_PREFIXES.iter().any(|p| low.starts_with(p))
}

/// Where screenshots land: the macOS setting (else Desktop), and Downloads.
pub fn screenshot_dirs(home: &Path) -> Vec<PathBuf> {
    // Tests and demo screenshots point this at a made-up folder.
    if let Some(v) = std::env::var_os("DISKDIET_SCREENSHOT_DIR") {
        return std::env::split_paths(&v).collect();
    }
    let mut v = Vec::new();
    if cfg!(target_os = "macos") {
        let set = Command::new("defaults")
            .args(["read", "com.apple.screencapture", "location"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());
        v.push(match set {
            Some(s) => expand_tilde(&s, home),
            None => home.join("Desktop"),
        });
    } else {
        v.push(home.join("Pictures/Screenshots"));
    }
    v.push(home.join("Downloads"));
    v.dedup();
    v
}

/// Files Spotlight marks as screen captures (any language). Empty when
/// Spotlight is off or not on macOS.
fn spotlight_shots(dir: &Path) -> HashSet<PathBuf> {
    if !cfg!(target_os = "macos") || std::env::var_os("DISKDIET_SCREENSHOT_DIR").is_some() {
        return HashSet::new();
    }
    Command::new("mdfind")
        .arg("-onlyin")
        .arg(dir)
        .arg("kMDItemIsScreenCapture == 1")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Screenshots and recordings older than `days`, one row per folder and month.
pub fn screenshots(home: &Path, days: u32) -> Vec<Extra> {
    let cutoff = SystemTime::now() - Duration::from_secs(u64::from(days) * 86_400);
    let mut out = Vec::new();
    for dir in screenshot_dirs(home) {
        let marked = spotlight_shots(&dir);
        let mut months: BTreeMap<String, Vec<(PathBuf, SystemTime)>> = BTreeMap::new();
        for f in files(&dir) {
            if !(marked.contains(&f) || is_screenshot_name(&name(&f))) {
                continue;
            }
            let Some(t) = mtime(&f).filter(|t| *t < cutoff) else {
                continue;
            };
            let secs = t
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            months
                .entry(date_string(secs)[..7].to_string())
                .or_default()
                .push((f, t));
        }
        for (month, list) in months.into_iter().rev() {
            let paths: Vec<PathBuf> = list.iter().map(|(p, _)| p.clone()).collect();
            let mut r = Extra::row(
                Group::Files,
                "Screenshots",
                format!(
                    "{month} ({} file{})",
                    paths.len(),
                    if paths.len() == 1 { "" } else { "s" }
                ),
                pretty(&dir, home),
                Action::Trash(paths.clone()),
            );
            r.size = paths.iter().map(|p| size_of(p)).sum();
            r.modified = list.iter().map(|(_, t)| *t).max();
            r.reveal = paths.first().cloned();
            r.warn = Some(TRASH_NOTE.into());
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_names() {
        assert_eq!(
            installer_key("Slack-4.39.95-macOS.dmg").as_deref(),
            Some("slack")
        );
        assert_eq!(
            installer_key("Google Chrome.dmg").as_deref(),
            Some("googlechrome")
        );
        assert_eq!(installer_key("Docker.dmg").as_deref(), Some("docker"));
        assert_eq!(installer_key("Xcode_15.4.xip").as_deref(), Some("xcode"));
        assert_eq!(
            installer_key("Firefox 128.0.dmg").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            installer_key("zoomusInstallerFull.pkg").as_deref(),
            Some("zoomusinstallerfull")
        );
        assert_eq!(installer_key("notes.txt"), None);
        assert_eq!(installer_key("1.2.3.zip"), None);
        assert_eq!(squash("Google Chrome"), "googlechrome");
    }

    #[test]
    fn screenshot_names() {
        assert!(is_screenshot_name("Screenshot 2025-03-01 at 10.11.12.png"));
        assert!(is_screenshot_name(
            "Screen Recording 2025-03-01 at 10.11.12.mov"
        ));
        assert!(is_screenshot_name(
            "Bildschirmfoto 2025-03-01 um 10.11.12.png"
        ));
        assert!(is_screenshot_name(
            "スクリーンショット 2025-03-01 10.11.12.png"
        ));
        assert!(is_screenshot_name(
            "Screenshot from 2025-03-01 10-11-12.png"
        ));
        assert!(!is_screenshot_name("Screenshot notes.txt"));
        assert!(!is_screenshot_name("holiday.png"));
    }
}
