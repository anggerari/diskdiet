//! Package managers that keep old versions around: Homebrew on macOS (and
//! Linux), Flatpak, Snap and old kernels on Linux.
//!
//! Anything that needs `sudo` is only shown, with the command to run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::extras::{name, pretty, size_of, subdirs, version_key, Action, Extra, Group};
use crate::util::has_command;

fn brew(args: &[&str]) -> Option<String> {
    let out = Command::new("brew")
        .args(args)
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Old formula and cask versions from `brew cleanup -n`, by package name.
/// Download cache lines are skipped (the Homebrew cache row covers those).
pub fn parse_cleanup(text: &str) -> BTreeMap<String, Vec<PathBuf>> {
    let mut out: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("Would remove: ") else {
            continue;
        };
        // "/opt/homebrew/Cellar/node/20.1.0 (2,345 files, 60MB)"
        let path = rest
            .rsplit_once(" (")
            .map(|(p, _)| p)
            .unwrap_or(rest)
            .trim();
        for marker in ["/Cellar/", "/Caskroom/"] {
            if let Some(i) = path.find(marker) {
                let pkg = path[i + marker.len()..].split('/').next().unwrap_or("");
                if !pkg.is_empty() {
                    out.entry(pkg.to_string())
                        .or_default()
                        .push(PathBuf::from(path));
                }
            }
        }
    }
    out
}

/// Formula names from `brew autoremove -n`.
pub fn parse_autoremove(text: &str) -> Vec<String> {
    let mut lines = text.lines().skip_while(|l| !l.starts_with("==> Would"));
    if lines.next().is_none() {
        return Vec::new();
    }
    lines
        .map(str::trim)
        .take_while(|l| !l.is_empty() && !l.starts_with("==>"))
        .flat_map(|l| l.split_whitespace())
        .map(String::from)
        .collect()
}

pub fn homebrew() -> Vec<Extra> {
    // Demo screenshots and tests leave the real Homebrew out.
    if !has_command("brew") || std::env::var_os("DISKDIET_NO_BREW").is_some() {
        return Vec::new();
    }
    let (cleanup, auto, prefix) = std::thread::scope(|s| {
        let a = s.spawn(|| brew(&["cleanup", "-n", "--prune=all"]));
        let b = s.spawn(|| brew(&["autoremove", "-n"]));
        let c = s.spawn(|| brew(&["--prefix"]));
        (
            a.join().ok().flatten(),
            b.join().ok().flatten(),
            c.join().ok().flatten(),
        )
    });
    let mut out = Vec::new();
    for (pkg, paths) in parse_cleanup(&cleanup.unwrap_or_default()) {
        let mut r = Extra::row(
            Group::Dev,
            "Homebrew",
            format!("{pkg}: old versions ({})", paths.len()),
            paths.iter().map(|p| name(p)).collect::<Vec<_>>().join(", "),
            Action::Command {
                program: "brew".into(),
                args: vec!["cleanup".into(), pkg.clone()],
                cwd: None,
            },
        );
        r.size = paths.iter().map(|p| size_of(p)).sum();
        r.reveal = paths.first().cloned();
        r.selected = true;
        out.push(r);
    }
    let unused = parse_autoremove(&auto.unwrap_or_default());
    if !unused.is_empty() {
        let cellar = PathBuf::from(prefix.unwrap_or_default().trim()).join("Cellar");
        let mut r = Extra::row(
            Group::Dev,
            "Homebrew",
            format!("Unused dependencies ({})", unused.len()),
            unused.join(", "),
            Action::Command {
                program: "brew".into(),
                args: vec!["autoremove".into()],
                cwd: None,
            },
        );
        r.size = unused.iter().map(|n| size_of(&cellar.join(n))).sum();
        r.reveal = Some(cellar);
        r.warn = Some("nothing installed needs these".into());
        out.push(r);
    }
    out
}

// ───────────────────────────── Linux ─────────────────────────────

fn flatpak(home: &Path) -> Vec<Extra> {
    let caches: Vec<PathBuf> = subdirs(&home.join(".var/app"))
        .into_iter()
        .map(|a| a.join("cache"))
        .filter(|c| c.is_dir())
        .collect();
    let mut out = Vec::new();
    if !caches.is_empty() {
        let mut r = Extra::row(
            Group::Dev,
            "Flatpak",
            format!("App caches ({})", caches.len()),
            pretty(&home.join(".var/app"), home),
            Action::Contents(caches.clone()),
        );
        r.size = caches.iter().map(|c| size_of(c)).sum();
        r.selected = true;
        r.auto = true;
        r.reveal = Some(home.join(".var/app"));
        out.push(r);
    }
    if has_command("flatpak") {
        let mut r = Extra::row(
            Group::Dev,
            "Flatpak",
            "Runtimes no app uses".into(),
            "flatpak uninstall --unused --user".into(),
            Action::Command {
                program: "flatpak".into(),
                args: ["uninstall", "--unused", "--user", "--noninteractive"]
                    .map(String::from)
                    .to_vec(),
                cwd: None,
            },
        );
        r.warn = Some("size unknown until it runs".into());
        out.push(r);
    }
    out
}

/// Disabled revisions from `snap list --all`: (name, revision).
pub fn parse_snap_list(text: &str) -> Vec<(String, String)> {
    text.lines()
        .skip(1)
        .filter(|l| l.contains("disabled"))
        .filter_map(|l| {
            let c: Vec<&str> = l.split_whitespace().collect();
            Some((c.first()?.to_string(), c.get(2)?.to_string()))
        })
        .collect()
}

fn snap() -> Vec<Extra> {
    if !has_command("snap") {
        return Vec::new();
    }
    let Ok(out) = Command::new("snap").args(["list", "--all"]).output() else {
        return Vec::new();
    };
    parse_snap_list(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .map(|(n, rev)| {
            let file = PathBuf::from(format!("/var/lib/snapd/snaps/{n}_{rev}.snap"));
            let cmd = format!("sudo snap remove {n} --revision={rev}");
            let mut r = Extra::row(
                Group::Dev,
                "Snap",
                format!("{n} (old revision {rev})"),
                cmd.clone(),
                Action::Report(cmd),
            );
            r.size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            r.warn = Some("needs sudo: run the command shown".into());
            r
        })
        .collect()
}

/// Kernel versions in /boot other than the running one and the newest.
pub fn old_kernels(boot_files: &[String], running: &str) -> Vec<String> {
    let mut vers: Vec<String> = boot_files
        .iter()
        .filter_map(|f| f.strip_prefix("vmlinuz-").map(String::from))
        .collect();
    vers.sort_by_key(|v| version_key(v));
    vers.dedup();
    vers.pop();
    vers.retain(|v| v != running);
    vers
}

fn kernels() -> Vec<Extra> {
    let boot: Vec<String> = fs::read_dir("/boot")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let running = Command::new("uname")
        .arg("-r")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if running.is_empty() {
        return Vec::new();
    }
    let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let cmd = if os.contains("debian") || os.contains("ubuntu") {
        "sudo apt autoremove --purge"
    } else if os.contains("fedora") || os.contains("rhel") {
        "sudo dnf remove --oldinstallonly"
    } else {
        "your package manager's command for old kernels"
    };
    old_kernels(&boot, &running)
        .into_iter()
        .map(|v| {
            let mut r = Extra::row(
                Group::Dev,
                "Linux kernel",
                format!("Old kernel {v}"),
                cmd.into(),
                Action::Report(cmd.into()),
            );
            r.size = boot
                .iter()
                .filter(|f| f.ends_with(&format!("-{v}")) || f.ends_with(&format!("-{v}.img")))
                .map(|f| size_of(&Path::new("/boot").join(f)))
                .sum::<u64>()
                + size_of(&Path::new("/lib/modules").join(&v));
            r.warn = Some("needs sudo: run the command shown".into());
            r
        })
        .collect()
}

pub fn linux(home: &Path) -> Vec<Extra> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let mut out = flatpak(home);
    out.extend(snap());
    out.extend(kernels());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brew_cleanup_output() {
        let t = "Warning: Skipping /opt/homebrew/Cellar/x/1: most recent version 2 not installed\n\
                 Would remove: /opt/homebrew/Cellar/node/20.1.0 (2,345 files, 60MB)\n\
                 Would remove: /opt/homebrew/Cellar/node/21.0.0 (2,345 files, 61MB)\n\
                 Would remove: /Users/u/Library/Caches/Homebrew/node--22.0.0 (20MB)\n\
                 Would remove: /opt/homebrew/Caskroom/some-app/1.2 (3 files, 90MB)\n";
        let m = parse_cleanup(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m["node"].len(), 2);
        assert_eq!(
            m["some-app"][0],
            PathBuf::from("/opt/homebrew/Caskroom/some-app/1.2")
        );
    }

    #[test]
    fn brew_autoremove_output() {
        let t = "==> Would autoremove 2 unneeded formulae:\nlibfoo\nlibbar\n";
        assert_eq!(parse_autoremove(t), vec!["libfoo", "libbar"]);
        assert!(parse_autoremove("").is_empty());
    }

    #[test]
    fn snaps_and_kernels() {
        let t = "Name  Version  Rev  Tracking  Publisher  Notes\n\
                 core  16  100  latest/stable  canonical  core,disabled\n\
                 core  16  101  latest/stable  canonical  core\n";
        assert_eq!(parse_snap_list(t), vec![("core".into(), "100".into())]);
        let boot: Vec<String> = [
            "vmlinuz-6.8.0-40-generic",
            "vmlinuz-6.8.0-45-generic",
            "vmlinuz-6.8.0-49-generic",
            "initrd.img-6.8.0-40-generic",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            old_kernels(&boot, "6.8.0-45-generic"),
            vec!["6.8.0-40-generic"]
        );
    }
}
