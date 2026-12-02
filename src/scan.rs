use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rayon::prelude::*;
use walkdir::WalkDir;

use crate::config::CustomRule;
use crate::targets::{is_artifact_name, CacheDef, CACHES, RULES};
use crate::util::dir_size;

pub struct Artifact {
    pub path: PathBuf,
    pub kind: String,
    pub size: u64,
    /// Most recent modification time of the owning project (excluding artifacts).
    pub last_modified: Option<SystemTime>,
}

pub struct Cache {
    pub def: &'static CacheDef,
    pub paths: Vec<PathBuf>,
    pub size: u64,
}

pub(crate) fn match_rule(name: &str, parent: &Path, custom: &[CustomRule]) -> Option<String> {
    if let Some(r) = RULES
        .iter()
        .find(|r| r.dir == name && r.marker.matches(parent))
    {
        return Some(r.kind.to_string());
    }
    custom
        .iter()
        .find(|r| {
            r.dir == name
                && (r.markers.is_empty() || r.markers.iter().any(|m| parent.join(m).exists()))
        })
        .map(|r| r.kind.clone())
}

fn should_skip(name: &str, path: &Path, home: &Path) -> bool {
    // Hidden folders (.git, .config, .cache, ...) are never projects; global
    // caches are handled separately. ~/Library is macOS app data.
    name.starts_with('.') || (name == "Library" && path.parent() == Some(home))
}

/// Files that pin a toolchain version for a project.
pub const PIN_FILES: &[&str] = &[
    ".nvmrc",
    ".node-version",
    ".python-version",
    "rust-toolchain",
    "rust-toolchain.toml",
    "go.mod",
    ".sdkmanrc",
];

/// Folder sizes are kept this many levels below each scanned folder.
pub const FOLDER_DEPTH: usize = 3;

/// What one walk over the scanned folders found.
#[derive(Default)]
pub struct Walk {
    /// Artifact folders (not measured yet) and their kind.
    pub artifacts: Vec<(PathBuf, String)>,
    /// Toolchain pin files (see `PIN_FILES`).
    pub pins: Vec<PathBuf>,
    /// Bytes of plain files under each folder up to `FOLDER_DEPTH` levels
    /// down, artifacts and hidden folders not included. Only with `sizes`.
    pub folders: HashMap<PathBuf, u64>,
}

/// Walk `roots` and return every artifact folder found (without measuring).
pub fn find_artifacts(
    roots: &[PathBuf],
    home: &Path,
    custom: &[CustomRule],
    progress: &(dyn Fn(&str) + Sync),
) -> Vec<(PathBuf, String)> {
    walk(roots, home, custom, false, progress).artifacts
}

/// Walk `roots` once: artifact folders, toolchain pins and (with `sizes`)
/// folder sizes.
pub fn walk(
    roots: &[PathBuf],
    home: &Path,
    custom: &[CustomRule],
    sizes: bool,
    progress: &(dyn Fn(&str) + Sync),
) -> Walk {
    let mut w = Walk::default();
    let mut visited: u64 = 0;
    for root in roots {
        let mut it = WalkDir::new(root).follow_links(false).into_iter();
        while let Some(entry) = it.next() {
            let Ok(entry) = entry else { continue };
            if entry.depth() == 0 {
                continue;
            }
            if !entry.file_type().is_dir() {
                let name = entry.file_name().to_string_lossy();
                if PIN_FILES.contains(&name.as_ref()) {
                    w.pins.push(entry.path().to_path_buf());
                }
                if sizes && entry.depth() > 1 {
                    let bytes = entry.metadata().map(|m| disk_bytes(&m)).unwrap_or(0);
                    add_to_parents(&mut w.folders, entry.path(), entry.depth(), bytes);
                }
                continue;
            }
            visited += 1;
            if visited.is_multiple_of(500) {
                progress(&format!(
                    "Scanning… {visited} folders, {} found",
                    w.artifacts.len()
                ));
            }
            let name = entry.file_name().to_string_lossy();
            let path = entry.path();
            if let Some(parent) = path.parent() {
                if let Some(kind) = match_rule(&name, parent, custom) {
                    w.artifacts.push((path.to_path_buf(), kind));
                    it.skip_current_dir();
                    continue;
                }
            }
            if should_skip(&name, path, home) {
                it.skip_current_dir();
            }
        }
    }
    w.artifacts.sort();
    w.artifacts.dedup_by(|a, b| a.0 == b.0);
    w
}

/// Add `bytes` to the folders above `path` (at `depth` below a scanned
/// folder) that are at most `FOLDER_DEPTH` levels down.
pub fn add_to_parents(folders: &mut HashMap<PathBuf, u64>, path: &Path, depth: usize, bytes: u64) {
    let mut dir = path.parent();
    let mut d = depth - 1;
    while let Some(p) = dir {
        if d == 0 {
            break;
        }
        if d <= FOLDER_DEPTH {
            match folders.get_mut(p) {
                Some(v) => *v += bytes,
                None => {
                    folders.insert(p.to_path_buf(), bytes);
                }
            }
        }
        dir = p.parent();
        d -= 1;
    }
}

fn disk_bytes(m: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        m.blocks() * 512
    }
    #[cfg(not(unix))]
    m.len()
}

fn project_mtime(project: &Path) -> Option<SystemTime> {
    fs::read_dir(project)
        .ok()?
        .flatten()
        .filter(|e| !is_artifact_name(&e.file_name().to_string_lossy()))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max()
}

/// Measure sizes in parallel.
pub fn measure(found: Vec<(PathBuf, String)>) -> Vec<Artifact> {
    found
        .into_par_iter()
        .map(|(path, kind)| Artifact {
            size: dir_size(&path),
            last_modified: path.parent().and_then(project_mtime),
            path,
            kind,
        })
        .collect()
}

pub fn find_caches(home: &Path, skip: &[String]) -> Vec<Cache> {
    CACHES
        .par_iter()
        .filter(|def| !skip.iter().any(|s| s.eq_ignore_ascii_case(def.name)))
        .filter_map(|def| {
            let paths: Vec<PathBuf> = def
                .paths
                .iter()
                .map(|p| home.join(p))
                .filter(|p| p.is_dir())
                .collect();
            if paths.is_empty() {
                return None;
            }
            let size = paths.iter().map(|p| dir_size(p)).sum();
            Some(Cache { def, paths, size })
        })
        .collect()
}

/// Delete everything inside `dir`, keeping `dir` itself (tools expect cache roots to exist).
pub fn clear_dir_contents(dir: &Path) -> io::Result<()> {
    let mut first_err = None;
    for entry in fs::read_dir(dir)? {
        let res = entry.and_then(|e| {
            if e.file_type()?.is_dir() {
                fs::remove_dir_all(e.path())
            } else {
                fs::remove_file(e.path())
            }
        });
        if let Err(e) = res {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("diskdiet-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_only_real_artifacts() {
        let root = tmp("scan");
        // Real node project
        fs::create_dir_all(root.join("web/node_modules/left-pad")).unwrap();
        fs::write(root.join("web/package.json"), "{}").unwrap();
        // node_modules nested inside node_modules must not be reported twice
        fs::create_dir_all(root.join("web/node_modules/a/node_modules")).unwrap();
        // Rust project
        fs::create_dir_all(root.join("crab/target/debug")).unwrap();
        fs::write(root.join("crab/Cargo.toml"), "").unwrap();
        // A hand-written `build` folder with no build system marker: keep it
        fs::create_dir_all(root.join("docs/build")).unwrap();
        // A `target` folder without Cargo.toml: keep it
        fs::create_dir_all(root.join("misc/target")).unwrap();
        // Custom rule: vite `dist`
        fs::create_dir_all(root.join("site/dist")).unwrap();
        fs::write(root.join("site/vite.config.ts"), "").unwrap();

        let custom = vec![CustomRule {
            dir: "dist".into(),
            markers: vec!["vite.config.ts".into()],
            kind: "Vite".into(),
        }];
        let found = find_artifacts(
            std::slice::from_ref(&root),
            Path::new("/nonexistent"),
            &custom,
            &|_| {},
        );
        let mut names: Vec<_> = found
            .iter()
            .map(|(p, k)| (p.strip_prefix(&root).unwrap().to_path_buf(), k.as_str()))
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                (PathBuf::from("crab/target"), "Rust"),
                (PathBuf::from("site/dist"), "Vite"),
                (PathBuf::from("web/node_modules"), "Node"),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn walk_finds_pins_and_folder_sizes() {
        let root = tmp("walk");
        fs::create_dir_all(root.join("app/src/deep/er")).unwrap();
        fs::write(root.join("app/.nvmrc"), "18\n").unwrap();
        fs::write(root.join("app/src/a.txt"), vec![1u8; 10_000]).unwrap();
        fs::write(root.join("app/src/deep/er/b.txt"), vec![1u8; 10_000]).unwrap();
        let w = walk(
            std::slice::from_ref(&root),
            Path::new("/nonexistent"),
            &[],
            true,
            &|_| {},
        );
        assert_eq!(w.pins, vec![root.join("app/.nvmrc")]);
        let app = w.folders[&root.join("app")];
        let src = w.folders[&root.join("app/src")];
        assert!(app >= 20_000 && src >= 20_000 && app >= src);
        assert!(!w.folders.contains_key(&root.join("app/src/deep/er")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clears_contents_but_keeps_dir() {
        let root = tmp("clear");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("f.txt"), "x").unwrap();
        clear_dir_contents(&root).unwrap();
        assert!(root.is_dir());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }
}
