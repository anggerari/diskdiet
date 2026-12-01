//! Your own files that take a lot of space: iPhone/iPad backups, Mail and
//! Messages attachments, Time Machine local snapshots. macOS only.
//!
//! Mail, Messages and backups are protected by macOS. Without Full Disk
//! Access reading them just fails (no prompt), and we say so instead.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use walkdir::WalkDir;

use crate::extras::{newest_mtime, pretty, read_plist, size_of, subdirs, Action, Extra, Group};
use crate::util::{dir_size, human_bytes};

pub struct Found {
    pub items: Vec<Extra>,
    /// Something protected couldn't be read: Full Disk Access is missing.
    pub needs_access: bool,
}

/// True when `dir` exists but macOS won't let us read it.
fn denied(dir: &Path) -> bool {
    matches!(fs::read_dir(dir), Err(e) if e.kind() == ErrorKind::PermissionDenied)
}

/// Opens System Settings at Privacy & Security → Full Disk Access.
pub const ACCESS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

pub fn find(home: &Path) -> Found {
    let mut f = Found {
        items: Vec::new(),
        needs_access: false,
    };
    if !cfg!(target_os = "macos") {
        return f;
    }
    let mail = home.join("Library/Mail");
    let backups = home.join("Library/Application Support/MobileSync/Backup");
    let messages = home.join("Library/Messages");
    if [&mail, &backups, &messages].iter().any(|d| denied(d)) {
        f.needs_access = true;
    }
    f.items.extend(ios_backups(&backups, home));
    f.items.extend(mail_rows(home));
    f.items.extend(messages_row(home));
    f.items.extend(snapshots());
    f
}

// ───────────────────────────── iOS backups ─────────────────────────────

pub fn ios_backups(dir: &Path, home: &Path) -> Vec<Extra> {
    subdirs(dir)
        .into_iter()
        .map(|b| {
            let info = read_plist(&b.join("Info.plist"));
            let get = |k: &str| {
                info.as_ref()
                    .and_then(|v| v.get(k)?.as_str().map(String::from))
            };
            let device = get("Device Name").unwrap_or_else(|| "Unknown device".into());
            let model = get("Product Name").or_else(|| get("Product Type"));
            let date = get("Last Backup Date").map(|d| d.chars().take(10).collect::<String>());
            let mut r = Extra::row(
                Group::Personal,
                "iOS backup",
                device,
                [
                    model,
                    date.map(|d| format!("last backup {d}")),
                    Some(pretty(&b, home)),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
                Action::Remove(vec![b.clone()]),
            );
            r.size = dir_size(&b);
            r.modified = newest_mtime(&b);
            r.reveal = Some(b);
            r.warn = Some("a device backup: keep it unless you have a newer one".into());
            r
        })
        .collect()
}

// ───────────────────────────── Mail & Messages ─────────────────────────────

/// The biggest file under `dir`, for the row's detail.
fn biggest(dir: &Path) -> Option<(PathBuf, u64)> {
    WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| Some((e.path().to_path_buf(), e.metadata().ok()?.len())))
        .max_by_key(|(_, s)| *s)
}

fn biggest_note(dir: &Path) -> Option<String> {
    biggest(dir).map(|(p, s)| {
        format!(
            "biggest: {} ({})",
            p.file_name().unwrap_or_default().to_string_lossy(),
            human_bytes(s)
        )
    })
}

/// `~/Library/Mail/V10/<account>/<mailbox>/.../Attachments` folders.
fn mail_attachment_dirs(mail: &Path) -> Vec<PathBuf> {
    WalkDir::new(mail)
        .follow_links(false)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| e.file_type().is_dir())
        .flatten()
        .filter(|e| e.file_name() == "Attachments")
        .map(|e| e.into_path())
        .collect()
}

fn mail_rows(home: &Path) -> Vec<Extra> {
    let mail = home.join("Library/Mail");
    if denied(&mail) || !mail.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let dirs = mail_attachment_dirs(&mail);
    let size: u64 = dirs.iter().map(|d| dir_size(d)).sum();
    if size > 0 {
        let mut r = Extra::row(
            Group::Personal,
            "Mail",
            "Attachments kept by Mail".into(),
            dirs.iter()
                .max_by_key(|d| dir_size(d))
                .and_then(|d| biggest_note(d))
                .unwrap_or_default(),
            Action::Report(
                "In Mail, select big messages and choose Message → Remove Attachments".into(),
            ),
        );
        r.size = size;
        r.reveal = Some(mail.clone());
        r.warn = Some("your email: diskdiet only shows this".into());
        out.push(r);
    }
    // Copies of attachments you opened. Mail makes them again when needed.
    let downloads = home.join("Library/Containers/com.apple.mail/Data/Library/Mail Downloads");
    let size = if downloads.is_dir() {
        dir_size(&downloads)
    } else {
        0
    };
    if size > 0 {
        let mut r = Extra::row(
            Group::Personal,
            "Mail",
            "Mail Downloads (opened attachments)".into(),
            pretty(&downloads, home),
            Action::Contents(vec![downloads.clone()]),
        );
        r.size = size;
        r.modified = newest_mtime(&downloads);
        r.reveal = Some(downloads);
        r.process = Some("Mail");
        out.push(r);
    }
    out
}

fn messages_row(home: &Path) -> Option<Extra> {
    let dir = home.join("Library/Messages/Attachments");
    if denied(&dir) || !dir.is_dir() {
        return None;
    }
    let mut r = Extra::row(
        Group::Personal,
        "Messages",
        "Photos and files in your chats".into(),
        biggest_note(&dir).unwrap_or_default(),
        Action::Report(
            "In Messages: Settings → General → Keep messages, or delete attachments from a chat's Info".into(),
        ),
    );
    r.size = size_of(&dir);
    r.reveal = Some(dir);
    r.warn = Some("your messages: diskdiet only shows this".into());
    Some(r)
}

// ───────────────────────────── Time Machine ─────────────────────────────

/// Dates from `tmutil listlocalsnapshotdates /`, e.g. "2025-03-01-101500".
pub fn parse_snapshot_dates(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| l.len() >= 10 && l.as_bytes()[0].is_ascii_digit() && l.contains('-'))
        .map(String::from)
        .collect()
}

fn snapshots() -> Option<Extra> {
    let out = Command::new("tmutil")
        .args(["listlocalsnapshotdates", "/"])
        .output()
        .ok()?;
    let dates = parse_snapshot_dates(&String::from_utf8_lossy(&out.stdout));
    if dates.is_empty() {
        return None;
    }
    let mut r = Extra::row(
        Group::Personal,
        "Time Machine",
        format!("Local snapshots ({})", dates.len()),
        format!(
            "{} to {} · macOS doesn't say how big they are",
            &dates[0][..10],
            &dates[dates.len() - 1][..10]
        ),
        Action::Command {
            program: "tmutil".into(),
            // Ask macOS to free as much as it can, at the highest urgency.
            args: ["thinlocalsnapshots", "/", "999999999999999", "4"]
                .map(String::from)
                .to_vec(),
            cwd: None,
        },
    );
    r.modified = Some(SystemTime::now());
    r.warn = Some("size unknown: the real amount shows after thinning".into());
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_dates() {
        let t = "Snapshot dates for disk /:\n2025-03-01-101500\n2025-03-02-111500\n";
        assert_eq!(
            parse_snapshot_dates(t),
            vec!["2025-03-01-101500", "2025-03-02-111500"]
        );
        assert!(parse_snapshot_dates("Snapshot dates for disk /:\n").is_empty());
    }

    #[test]
    fn backups_are_never_selected() {
        let d = std::env::temp_dir().join(format!("diskdiet-personal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let b = d.join("00008110-ABC");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("Manifest.db"), vec![0u8; 4096]).unwrap();
        let rows = ios_backups(&d, &d);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].selected && !rows[0].auto);
        assert!(rows[0].size > 0);
        fs::remove_dir_all(d).unwrap();
    }
}
