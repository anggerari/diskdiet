//! Optional user config at `~/.config/diskdiet/config.toml`
//! (or `$XDG_CONFIG_HOME/diskdiet/config.toml`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::util::expand_tilde;

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Folders to scan when none are given on the command line.
    pub paths: Vec<String>,
    /// Never touch anything inside these folders.
    pub protected: Vec<String>,
    /// Skip any path that has one of these folder names in it.
    pub exclude: Vec<String>,
    /// Default for `--older-than` (e.g. "14d").
    pub older_than: Option<String>,
    /// Default for `--min-size` (e.g. "10MB").
    pub min_size: Option<String>,
    /// Move to Trash instead of deleting permanently.
    pub trash: bool,
    /// "numbers" (default) or "tui".
    pub picker: Option<String>,
    /// Use tool commands (pnpm store prune, brew cleanup, ...) where possible. Default true.
    pub smart_caches: Option<bool>,
    /// Cache names to ignore, e.g. ["Maven repository", "Trash"].
    pub skip_caches: Vec<String>,
    /// Minimum size for "big files" mode (e.g. "500MB").
    pub big_min_size: Option<String>,
    /// Folders searched in "big files" mode.
    pub big_paths: Vec<String>,
    /// Desktop app: check GitHub once a day for a newer release. Default true.
    pub update_check: Option<bool>,
    /// Docker images to never list, as name patterns (e.g. "postgres:*").
    pub keep_docker: Vec<String>,
    /// Background cleanup: show a notification when it freed 100 MB or more. Default true.
    pub notify_after_clean: Option<bool>,
    /// AI coding tools: only offer chat history older than this many days. Default 30.
    pub ai_history_days: Option<u32>,
    /// Apps not opened for this many days count as unused. Default 90.
    pub unused_apps_days: Option<u32>,
    /// Minimum size for duplicate files (e.g. "1MB").
    pub dupes_min_size: Option<String>,
    /// Folders searched for duplicate files.
    pub dupes_paths: Vec<String>,
    /// Similar photos: largest difference (0-64) between two photos' hashes. Default 5.
    pub similar_distance: Option<u32>,
    /// Virtual machines not started for this many days are listed. Default 30.
    pub vm_unused_days: Option<u32>,
    /// Look for installers in Downloads whose app is installed. Default false.
    pub installers: bool,
    /// Look for old screenshots and screen recordings. Default false.
    pub screenshots: bool,
    /// Screenshots older than this many days are listed. Default 30.
    pub screenshots_days: Option<u32>,
    /// Where `diskdiet archive` writes archives. Default: next to the project.
    pub archive_dir: Option<String>,
    /// When the disk will be full within this long (e.g. "7d"), the alert job
    /// cleans what `clean --yes` would. Off by default.
    pub clean_before_full: Option<String>,
    /// Extra artifact rules.
    pub rules: Vec<CustomRule>,
    /// Per-project rules.
    pub project: Vec<ProjectRule>,
}

/// Rules for one project, or every project under a folder.
#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectRule {
    /// A project folder, a folder of projects, or a pattern with `*`.
    pub path: String,
    /// Artifact folder names to never offer here, e.g. ["node_modules"].
    pub keep: Vec<String>,
    /// Only offer artifacts once the project is untouched this long (e.g. "3d").
    pub older_than: Option<String>,
}

impl ProjectRule {
    pub fn matches(&self, project: &Path, home: &Path) -> bool {
        let rule = expand_tilde(&self.path, home);
        if self.path.contains('*') {
            crate::util::glob_match(&rule.to_string_lossy(), &project.to_string_lossy())
        } else {
            project.starts_with(&rule)
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CustomRule {
    /// Folder name to match, e.g. "dist".
    pub dir: String,
    /// The parent folder must contain one of these files. Empty = always match.
    #[serde(default)]
    pub markers: Vec<String>,
    /// Label shown in the "type" column.
    #[serde(default = "default_kind")]
    pub kind: String,
}

fn default_kind() -> String {
    "custom".into()
}

pub const TEMPLATE: &str = r#"# diskdiet config (beta)
# Every key is optional. Delete what you don't need.

# Folders to scan when you run `diskdiet clean` without paths.
# paths = ["~/code", "~/projects"]

# Never touch anything inside these folders.
# protected = ["~/code/client-work"]

# Skip any path that contains one of these folder names.
# exclude = ["keep-me"]

# Defaults for command-line flags.
# older_than = "14d"
# min_size = "10MB"

# Move things to the Trash instead of deleting them permanently.
# (Space is only freed once you empty the Trash.)
# trash = false

# Picker style: "numbers" or "tui" (full screen, arrow keys).
# picker = "numbers"

# Use `pnpm store prune`, `brew cleanup` and `uv cache prune` instead of
# wiping those caches.
# smart_caches = true

# Caches to ignore completely.
# skip_caches = ["Maven repository"]

# Big files mode.
# big_min_size = "500MB"
# big_paths = ["~/Downloads", "~/Desktop", "~/Documents", "~/Movies"]

# Desktop app: look for a newer release once a day (reads the public
# GitHub releases feed; nothing is downloaded or sent).
# update_check = true

# Docker images to never list (name patterns, * matches anything).
# keep_docker = ["postgres:*"]

# Background cleanup: notify when it freed 100 MB or more.
# notify_after_clean = true

# AI coding tools (Claude Code, Codex, ...): only offer chat history older
# than this many days. History is never removed without you picking it.
# ai_history_days = 30

# Apps not opened for this many days are listed as unused.
# unused_apps_days = 90

# Duplicate files: where to look and the smallest file worth it.
# dupes_paths = ["~/Downloads", "~/Desktop", "~/Documents", "~/Pictures", "~/Movies"]
# dupes_min_size = "1MB"

# Similar photos (`diskdiet dupes --similar`): how different two photos may
# be and still count as the same shot: 0 means identical, 64 anything.
# similar_distance = 5

# Virtual machines (`--vms`) not started for this many days are listed.
# vm_unused_days = 30

# Old installers in Downloads whose app is installed (`--installers`), and old
# screenshots and screen recordings (`--screenshots`). macOS may ask for
# permission to read Downloads and Desktop the first time. Never used by
# `clean --yes` or the background service.
# installers = false
# screenshots = false
# screenshots_days = 30

# `diskdiet archive`: where to write <project>.tar.zst (default: next to it).
# archive_dir = "~/Archives"

# Let the low-space alert job clean what `clean --yes` would when the disk
# will be full within this long.
# clean_before_full = "7d"

# Per-project rules. `path` is a project, a folder of projects, or a pattern.
# [[project]]
# path = "~/code/client-app"
# keep = ["node_modules"]   # never offer these here
# older_than = "3d"         # only once the project is untouched this long

# Extra folders to treat as junk.
# [[rules]]
# dir = "dist"
# markers = ["vite.config.ts", "vite.config.js"]
# kind = "Vite"
"#;

pub fn path(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("diskdiet/config.toml")
}

impl Config {
    pub fn load(home: &Path) -> Result<Self> {
        let p = path(home);
        if !p.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        Self::parse(&text).with_context(|| format!("invalid config {}", p.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    pub fn init(home: &Path) -> Result<PathBuf> {
        let p = path(home);
        if p.exists() {
            anyhow::bail!("{} already exists", p.display());
        }
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(&p, TEMPLATE)?;
        Ok(p)
    }
}

/// Write the desktop app's settings into the config file, keeping every
/// other key. (Comments in the file are not preserved.)
pub fn save_defaults(home: &Path, values: &[(&str, toml::Value)]) -> Result<PathBuf> {
    let p = path(home);
    let mut table: toml::Table = if p.exists() {
        toml::from_str(&fs::read_to_string(&p)?)
            .with_context(|| format!("invalid config {}", p.display()))?
    } else {
        toml::Table::new()
    };
    for (k, v) in values {
        table.insert((*k).to_string(), v.clone());
    }
    // Make sure the result still loads.
    let text = toml::to_string_pretty(&table)?;
    Config::parse(&text)?;
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(
        &p,
        format!("# diskdiet config (written by the desktop app)\n{text}"),
    )?;
    Ok(p)
}

/// The list keys "Never show this again" writes to.
pub const HIDE_KEYS: &[&str] = &["protected", "skip_caches", "keep_docker"];

fn edit_config(home: &Path, f: impl FnOnce(&mut toml_edit::DocumentMut) -> bool) -> Result<bool> {
    let p = path(home);
    let text = if p.exists() {
        fs::read_to_string(&p)?
    } else {
        String::new()
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("invalid config {}", p.display()))?;
    if !f(&mut doc) {
        return Ok(false);
    }
    let out = doc.to_string();
    Config::parse(&out)?;
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(&p, out)?;
    Ok(true)
}

/// Add `value` to the list `key` (e.g. "protected"), keeping the rest of the
/// file, comments included. Returns false when it was already there.
pub fn add_to_list(home: &Path, key: &str, value: &str) -> Result<bool> {
    edit_config(home, |doc| {
        let item = doc
            .entry(key)
            .or_insert_with(|| toml_edit::value(toml_edit::Array::new()));
        let Some(arr) = item.as_array_mut() else {
            return false;
        };
        if arr.iter().any(|v| v.as_str() == Some(value)) {
            return false;
        }
        arr.push(value);
        true
    })
}

/// Set a true/false key, keeping the rest of the file.
pub fn set_bool(home: &Path, key: &str, value: bool) -> Result<()> {
    edit_config(home, |doc| {
        doc[key] = toml_edit::value(value);
        true
    })
    .map(|_| ())
}

/// Set a string key, or remove it with None, keeping the rest of the file.
pub fn set_str(home: &Path, key: &str, value: Option<&str>) -> Result<()> {
    edit_config(home, |doc| {
        match value {
            Some(v) => doc[key] = toml_edit::value(v),
            None => {
                doc.remove(key);
            }
        }
        true
    })
    .map(|_| ())
}

/// Remove `value` from the list `key`. Returns false when it wasn't there.
pub fn remove_from_list(home: &Path, key: &str, value: &str) -> Result<bool> {
    edit_config(home, |doc| {
        let Some(arr) = doc.get_mut(key).and_then(|i| i.as_array_mut()) else {
            return false;
        };
        let before = arr.len();
        arr.retain(|v| v.as_str() != Some(value));
        before != arr.len()
    })
}

/// Add to (or create) the `[[project]]` rule for `path`: never offer
/// `keep` there, and/or only after `older_than`. Comments are kept.
pub fn add_project_rule(
    home: &Path,
    path: &str,
    keep: Option<&str>,
    older_than: Option<&str>,
) -> Result<()> {
    edit_config(home, |doc| {
        let arr = doc
            .entry("project")
            .or_insert_with(|| toml_edit::Item::ArrayOfTables(Default::default()));
        let Some(arr) = arr.as_array_of_tables_mut() else {
            return false;
        };
        let idx = arr
            .iter()
            .position(|t| t.get("path").and_then(|v| v.as_str()) == Some(path));
        let t = match idx {
            Some(i) => arr.get_mut(i).unwrap(),
            None => {
                let mut t = toml_edit::Table::new();
                t["path"] = toml_edit::value(path);
                arr.push(t);
                arr.get_mut(arr.len() - 1).unwrap()
            }
        };
        if let Some(k) = keep {
            let list = t
                .entry("keep")
                .or_insert_with(|| toml_edit::value(toml_edit::Array::new()));
            if let Some(a) = list.as_array_mut() {
                if !a.iter().any(|v| v.as_str() == Some(k)) {
                    a.push(k);
                }
            }
        }
        if let Some(o) = older_than {
            t["older_than"] = toml_edit::value(o);
        }
        true
    })
    .map(|_| ())
}

/// Remove the `[[project]]` rule for `path`.
pub fn remove_project_rule(home: &Path, path: &str) -> Result<bool> {
    edit_config(home, |doc| {
        let Some(arr) = doc
            .get_mut("project")
            .and_then(|i| i.as_array_of_tables_mut())
        else {
            return false;
        };
        let before = arr.len();
        arr.retain(|t| t.get("path").and_then(|v| v.as_str()) != Some(path));
        before != arr.len()
    })
}

impl Config {
    /// The first per-project rule for `project`.
    pub fn project_rule(&self, project: &Path, home: &Path) -> Option<&ProjectRule> {
        self.project.iter().find(|r| r.matches(project, home))
    }

    /// True when a Docker image named like `name` (e.g. "postgres:16") is in `keep_docker`.
    pub fn keeps_docker(&self, name: &str) -> bool {
        self.keep_docker
            .iter()
            .any(|p| crate::util::glob_match(p, name))
    }

    pub fn protected_paths(&self, home: &Path) -> Vec<PathBuf> {
        self.protected
            .iter()
            .map(|p| expand_tilde(p, home))
            .collect()
    }

    /// True when `path` must not be touched.
    pub fn is_protected(&self, path: &Path, home: &Path) -> bool {
        self.protected_paths(home)
            .iter()
            .any(|p| path.starts_with(p))
            || path.components().any(|c| {
                let c = c.as_os_str().to_string_lossy();
                self.exclude.iter().any(|e| *e == c)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses() {
        let c = Config::parse(TEMPLATE).unwrap();
        assert!(c.paths.is_empty());
    }

    #[test]
    fn full_config() {
        let c = Config::parse(
            r#"
            paths = ["~/code"]
            protected = ["~/code/keep"]
            exclude = ["vendor-lock"]
            trash = true
            similar_distance = 4
            vm_unused_days = 60
            installers = true
            screenshots = true
            screenshots_days = 14
            archive_dir = "~/Archives"
            clean_before_full = "7d"
            [[rules]]
            dir = "dist"
            markers = ["vite.config.ts"]
            "#,
        )
        .unwrap();
        let home = Path::new("/home/u");
        assert!(c.trash && c.installers && c.screenshots);
        assert_eq!(c.clean_before_full.as_deref(), Some("7d"));
        assert_eq!(c.rules[0].kind, "custom");
        assert!(c.is_protected(Path::new("/home/u/code/keep/node_modules"), home));
        assert!(c.is_protected(Path::new("/x/vendor-lock/node_modules"), home));
        assert!(!c.is_protected(Path::new("/home/u/code/app/node_modules"), home));
    }

    #[test]
    fn save_defaults_roundtrip() {
        let home = std::env::temp_dir().join(format!("diskdiet-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::remove_var("XDG_CONFIG_HOME");
        save_defaults(&home, &[("trash", toml::Value::Boolean(true))]).unwrap();
        save_defaults(
            &home,
            &[("paths", toml::Value::Array(vec!["~/code".into()]))],
        )
        .unwrap();
        let c = Config::load(&home).unwrap();
        assert!(c.trash);
        assert_eq!(c.paths, vec!["~/code"]);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn hide_and_unhide_keep_the_rest() {
        let home = std::env::temp_dir().join(format!("diskdiet-hide-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::remove_var("XDG_CONFIG_HOME");
        let p = path(&home);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            "# my notes\ntrash = true # keep this\nprotected = [\"~/keep\"]\n",
        )
        .unwrap();
        assert!(add_to_list(&home, "protected", "~/code/app/node_modules").unwrap());
        assert!(!add_to_list(&home, "protected", "~/code/app/node_modules").unwrap());
        assert!(add_to_list(&home, "keep_docker", "postgres:*").unwrap());
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("# my notes") && text.contains("# keep this"));
        let c = Config::load(&home).unwrap();
        assert!(c.trash);
        assert_eq!(c.protected, vec!["~/keep", "~/code/app/node_modules"]);
        assert!(c.keeps_docker("postgres:16"));
        assert!(!c.keeps_docker("redis:7"));
        assert!(remove_from_list(&home, "protected", "~/keep").unwrap());
        assert!(!remove_from_list(&home, "skip_caches", "nope").unwrap());
        let c = Config::load(&home).unwrap();
        assert_eq!(c.protected, vec!["~/code/app/node_modules"]);
        assert!(fs::read_to_string(&p).unwrap().contains("# my notes"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_rules() {
        let home = std::env::temp_dir().join(format!("diskdiet-prules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::remove_var("XDG_CONFIG_HOME");
        let p = path(&home);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "# mine\ntrash = true\n").unwrap();
        add_project_rule(&home, "~/code/app", Some("node_modules"), None).unwrap();
        add_project_rule(&home, "~/code/app", Some("node_modules"), Some("3d")).unwrap();
        add_project_rule(&home, "~/code/client-*", None, Some("1d")).unwrap();
        let c = Config::load(&home).unwrap();
        assert_eq!(c.project.len(), 2);
        assert_eq!(c.project[0].keep, vec!["node_modules"]);
        assert_eq!(c.project[0].older_than.as_deref(), Some("3d"));
        let h = Path::new("/home/u");
        assert!(c.project[0].matches(Path::new("/home/u/code/app"), h));
        assert!(c.project[0].matches(Path::new("/home/u/code/app/web"), h));
        assert!(!c.project[0].matches(Path::new("/home/u/code/apple"), h));
        assert!(c.project[1].matches(Path::new("/home/u/code/client-x"), h));
        assert!(fs::read_to_string(&p).unwrap().contains("# mine"));
        assert!(remove_project_rule(&home, "~/code/app").unwrap());
        assert_eq!(Config::load(&home).unwrap().project.len(), 1);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn rejects_typos() {
        assert!(Config::parse("trsh = true").is_err());
    }
}
