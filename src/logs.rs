//! Old log files and crash reports in your own folders. Safe to remove: apps
//! write new ones. System logs (`/Library/Logs`, `/var/log`) are never
//! touched; for journald there's only a note with the command to run.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use walkdir::WalkDir;

use crate::extras::{name, pretty, subdirs, Action, Extra, Group};
use crate::util::{has_command, human_bytes};

/// Log files older than this are listed.
pub const DAYS: u64 = 30;

fn cutoff() -> SystemTime {
    SystemTime::now() - Duration::from_secs(DAYS * 86_400)
}

/// Files under `dir` (not following symlinks) last changed before `cutoff`.
fn old_files(dir: &Path, cutoff: SystemTime) -> (Vec<PathBuf>, u64, Option<SystemTime>) {
    let mut files = Vec::new();
    let mut bytes = 0;
    let mut newest = None;
    for e in WalkDir::new(dir).follow_links(false).into_iter().flatten() {
        if !e.file_type().is_file() {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        if let Some(t) = m.modified().ok().filter(|t| *t < cutoff) {
            newest = newest.max(Some(t));
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                bytes += m.blocks() * 512;
            }
            #[cfg(not(unix))]
            {
                bytes += m.len();
            }
            files.push(e.into_path());
        }
    }
    (files, bytes, newest)
}

fn row(
    tool: &'static str,
    label: String,
    dir: &Path,
    home: &Path,
    cutoff: SystemTime,
) -> Option<Extra> {
    let (files, bytes, newest) = old_files(dir, cutoff);
    if files.is_empty() {
        return None;
    }
    let n = files.len();
    let mut r = Extra::row(
        Group::Dev,
        tool,
        format!("{label} ({n} file{})", if n == 1 { "" } else { "s" }),
        format!("{} · older than {DAYS} days", pretty(dir, home)),
        Action::Remove(files),
    );
    r.size = bytes;
    r.modified = newest;
    r.reveal = Some(dir.to_path_buf());
    r.selected = true;
    r.auto = true;
    Some(r)
}

/// Log folders to look in: one row each.
pub fn folders(home: &Path) -> Vec<(&'static str, String, PathBuf)> {
    let mut v = Vec::new();
    if cfg!(target_os = "macos") {
        let logs = home.join("Library/Logs");
        for d in subdirs(&logs) {
            let n = name(&d);
            if n == "DiagnosticReports" {
                v.push(("Crash reports", "DiagnosticReports".into(), d));
            } else {
                v.push(("Logs", n, d));
            }
        }
    } else {
        for base in [home.join(".cache"), home.join(".local/state")] {
            for app in subdirs(&base) {
                for l in ["log", "logs"] {
                    let d = app.join(l);
                    if d.is_dir() && !d.is_symlink() {
                        v.push(("Logs", name(&app), d));
                    }
                }
            }
        }
    }
    v
}

pub fn find(home: &Path) -> Vec<Extra> {
    let cutoff = cutoff();
    let mut out: Vec<Extra> = folders(home)
        .into_iter()
        .filter_map(|(tool, label, dir)| row(tool, label, &dir, home, cutoff))
        .collect();
    out.extend(journald());
    out
}

/// "Archived and active journals take up 1.2G in the file system."
pub fn parse_journal_usage(text: &str) -> Option<u64> {
    let i = text.find("take up ")?;
    let rest = &text[i + 8..];
    let size = rest.split_whitespace().next()?;
    crate::util::parse_size(size).ok()
}

/// The system journal needs root to clean: show the command.
fn journald() -> Option<Extra> {
    if cfg!(target_os = "macos") || !has_command("journalctl") {
        return None;
    }
    let out = Command::new("journalctl")
        .arg("--disk-usage")
        .output()
        .ok()?;
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let size = parse_journal_usage(&text)?;
    if size < 256 * 1024 * 1024 {
        return None;
    }
    let cmd = format!("sudo journalctl --vacuum-time={DAYS}d");
    let mut r = Extra::row(
        Group::Dev,
        "journald",
        "System journal".into(),
        format!("{} of system logs", human_bytes(size)),
        Action::Report(cmd.clone()),
    );
    r.size = size;
    r.warn = Some(format!("needs root: run `{cmd}`"));
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn journal_usage() {
        assert_eq!(
            parse_journal_usage("Archived and active journals take up 1.5G in the file system."),
            Some(1_610_612_736)
        );
        assert_eq!(parse_journal_usage("nope"), None);
    }

    #[test]
    fn only_old_files_in_own_folders() {
        let home = std::env::temp_dir().join(format!("diskdiet-logs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let dir = if cfg!(target_os = "macos") {
            home.join("Library/Logs/SomeApp")
        } else {
            home.join(".cache/someapp/logs")
        };
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.log");
        fs::write(&old, vec![1u8; 5000]).unwrap();
        fs::write(dir.join("new.log"), b"x").unwrap();
        let t = SystemTime::now() - Duration::from_secs(90 * 86_400);
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(t)
            .unwrap();
        let rows: Vec<Extra> = find(&home)
            .into_iter()
            .filter(|r| r.tool != "journald")
            .collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].selected && rows[0].auto);
        match &rows[0].action {
            Action::Remove(p) => assert_eq!(p, &vec![old]),
            _ => panic!("expected Remove"),
        }
        assert!(rows
            .iter()
            .all(|r| !r.detail.starts_with("/Library") && !r.detail.starts_with("/var")));
        fs::remove_dir_all(home).unwrap();
    }
}
