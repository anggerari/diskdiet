//! Identical files: same size, same start and end, then the same full hash.
//! The newest copy of each set is kept; the others are offered but never
//! selected for you.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rayon::prelude::*;
use walkdir::WalkDir;

use crate::extras::{pretty, Action, Extra, Group};

/// Folders searched by default (relative to home).
pub const DEFAULT_PATHS: &[&str] = &["Downloads", "Desktop", "Documents", "Pictures", "Movies"];

/// Files smaller than this aren't worth it.
pub const DEFAULT_MIN: u64 = 1024 * 1024;

/// Folders that are really one document (a Photos library, an app, a Logic
/// project): never look inside, since their files belong together.
const PACKAGES: &[&str] = &[
    "app",
    "photoslibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "lrlibrary",
    "lrdata",
    "xcodeproj",
    "xcworkspace",
    "bundle",
    "framework",
];

const EDGE: u64 = 64 * 1024;

#[derive(Clone, Debug)]
pub struct DupFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// A set of identical files, the one to keep first.
#[derive(Clone, Debug)]
pub struct Set {
    pub files: Vec<DupFile>,
}

impl Set {
    /// Bytes freed by removing every copy but one.
    pub fn wasted(&self) -> u64 {
        self.files.iter().skip(1).map(|f| f.size).sum()
    }
}

fn skip_dir(p: &Path) -> bool {
    let n = p
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    n.starts_with('.')
        || crate::targets::is_artifact_name(&n)
        || p.extension()
            .is_some_and(|e| PACKAGES.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

fn collect(roots: &[PathBuf], min: u64) -> Vec<DupFile> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for root in roots {
        let walk = WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !e.file_type().is_dir() || !skip_dir(e.path()));
        for e in walk.flatten() {
            if !e.file_type().is_file() {
                continue;
            }
            let n = e.file_name().to_string_lossy();
            if n.starts_with('.') {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            if m.len() < min {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // Hard links are one file; count them once.
                if !seen.insert((m.dev(), m.ino())) {
                    continue;
                }
            }
            #[cfg(not(unix))]
            let _ = &mut seen;
            out.push(DupFile {
                path: e.into_path(),
                size: m.len(),
                modified: m.modified().ok(),
            });
        }
    }
    out
}

fn edges(p: &Path, size: u64) -> Option<[u8; 32]> {
    let mut f = File::open(p).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; EDGE.min(size) as usize];
    f.read_exact(&mut buf).ok()?;
    h.update(&buf);
    if size > EDGE {
        f.seek(SeekFrom::Start(size.saturating_sub(EDGE))).ok()?;
        let mut buf = vec![0u8; EDGE.min(size) as usize];
        f.read_exact(&mut buf).ok()?;
        h.update(&buf);
    }
    Some(*h.finalize().as_bytes())
}

fn full(p: &Path) -> Option<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(p).ok()?).ok()?;
    Some(*h.finalize().as_bytes())
}

/// Split `files` into groups with the same `key`, keeping groups of 2+.
fn regroup<K, F>(groups: Vec<Vec<DupFile>>, key: F) -> Vec<Vec<DupFile>>
where
    K: std::hash::Hash + Eq + Send,
    F: Fn(&DupFile) -> Option<K> + Sync,
{
    groups
        .into_par_iter()
        .flat_map_iter(|g| {
            let keyed: Vec<(K, DupFile)> = g
                .into_par_iter()
                .filter_map(|f| Some((key(&f)?, f)))
                .collect();
            let mut by: HashMap<K, Vec<DupFile>> = HashMap::new();
            for (k, f) in keyed {
                by.entry(k).or_default().push(f);
            }
            by.into_values().filter(|v| v.len() > 1)
        })
        .collect()
}

/// Sets of identical files under `roots`, biggest waste first.
pub fn find(roots: &[PathBuf], min: u64) -> Vec<Set> {
    let files = collect(roots, min);
    let mut by_size: HashMap<u64, Vec<DupFile>> = HashMap::new();
    for f in files {
        by_size.entry(f.size).or_default().push(f);
    }
    let groups: Vec<Vec<DupFile>> = by_size.into_values().filter(|v| v.len() > 1).collect();
    let groups = regroup(groups, |f| edges(&f.path, f.size));
    let groups = regroup(groups, |f| full(&f.path));
    let mut sets: Vec<Set> = groups
        .into_iter()
        .map(|mut files| {
            // Keep the newest; on a tie, the shortest path.
            files.sort_by(|a, b| {
                b.modified
                    .cmp(&a.modified)
                    .then(a.path.as_os_str().len().cmp(&b.path.as_os_str().len()))
                    .then(a.path.cmp(&b.path))
            });
            Set { files }
        })
        .collect();
    sets.sort_by_key(|s| std::cmp::Reverse(s.wasted()));
    sets
}

/// One row per extra copy. `twin` is the copy that stays.
pub fn rows(sets: &[Set], home: &Path) -> Vec<Extra> {
    sets.iter()
        .flat_map(|s| {
            let keep = &s.files[0];
            s.files[1..].iter().map(move |f| copy_row(f, keep, home))
        })
        .collect()
}

pub fn copy_row(f: &DupFile, keep: &DupFile, home: &Path) -> Extra {
    let name = f
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = f.path.parent().map(|d| pretty(d, home)).unwrap_or_default();
    let mut r = Extra::row(
        Group::Dupe,
        "Duplicate",
        name,
        format!("in {dir} · same as {}", pretty(&keep.path, home)),
        Action::Remove(vec![f.path.clone()]),
    );
    r.size = f.size;
    r.modified = f.modified;
    r.reveal = Some(f.path.clone());
    r.twin = Some(keep.path.clone());
    r
}

/// Swap which copy is kept: `row` (a copy) becomes the kept one and its
/// twin becomes the row. Returns None if either file is gone.
pub fn swap(row: &Extra, home: &Path) -> Option<Extra> {
    let Action::Remove(paths) = &row.action else {
        return None;
    };
    let now_kept = paths.first()?;
    let twin = row.twin.as_ref()?;
    let m = fs::metadata(twin).ok()?;
    let f = DupFile {
        path: twin.clone(),
        size: m.len(),
        modified: m.modified().ok(),
    };
    let keep = DupFile {
        path: now_kept.clone(),
        size: row.size,
        modified: row.modified,
    };
    Some(copy_row(&f, &keep, home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_identical_files_only() {
        let d = std::env::temp_dir().join(format!("diskdiet-dupes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a")).unwrap();
        fs::create_dir_all(d.join("b")).unwrap();
        fs::create_dir_all(d.join("Pics.photoslibrary")).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let mut other = big.clone();
        other[150_000] ^= 1; // same size, same edges, different middle
        fs::write(d.join("a/report.pdf"), &big).unwrap();
        fs::write(d.join("b/report copy.pdf"), &big).unwrap();
        fs::write(d.join("b/almost.pdf"), &other).unwrap();
        fs::write(d.join("Pics.photoslibrary/img"), &big).unwrap();
        fs::write(d.join("a/small1"), b"tiny").unwrap();
        fs::write(d.join("a/small2"), b"tiny").unwrap();
        #[cfg(unix)]
        fs::hard_link(d.join("a/report.pdf"), d.join("a/hardlink.pdf")).unwrap();

        let sets = find(std::slice::from_ref(&d), 1000);
        assert_eq!(sets.len(), 1);
        let names: HashSet<String> = sets[0]
            .files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains("report copy.pdf"));
        assert_eq!(sets[0].wasted(), big.len() as u64);

        let rows = rows(&sets, &d);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].selected && !rows[0].auto);
        let swapped = swap(&rows[0], &d).unwrap();
        assert_eq!(swapped.twin.as_ref(), rows[0].reveal.as_ref());
        fs::remove_dir_all(d).unwrap();
    }
}
