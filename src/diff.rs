//! What grew: each scan saves the sizes of the biggest folders under the
//! scanned paths to `<data dir>/diskdiet/scans/<date>.json`, and `diff`
//! compares two of those files.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::util::{date_string, now_secs};

/// Folders kept per scan file.
pub const TOP: usize = 200;
/// Scan files kept.
pub const KEEP: usize = 12;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Snapshot {
    /// Unix seconds.
    pub at: u64,
    pub folders: Vec<Folder>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Change {
    pub path: PathBuf,
    pub before: u64,
    pub after: u64,
    /// `after - before`; negative when it shrank.
    pub change: i64,
}

pub fn dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("diskdiet/scans"))
}

/// The biggest `TOP` folders, biggest first.
pub fn top(folders: &HashMap<PathBuf, u64>) -> Vec<Folder> {
    let mut v: Vec<Folder> = folders
        .iter()
        .map(|(p, s)| Folder {
            path: p.clone(),
            size: *s,
        })
        .collect();
    v.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    v.truncate(TOP);
    v
}

/// Save today's folder sizes. A second scan on the same day is merged in
/// (its sizes win), so scanning two folders the same day keeps both.
pub fn save(folders: &HashMap<PathBuf, u64>) {
    if folders.is_empty() {
        return;
    }
    if let Some(d) = dir() {
        let _ = save_to(&d, folders, now_secs());
    }
}

pub fn save_to(dir: &Path, folders: &HashMap<PathBuf, u64>, at: u64) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let file = dir.join(format!("{}.json", date_string(at)));
    let mut all: HashMap<PathBuf, u64> = read(&file)
        .map(|s| s.folders.into_iter().map(|f| (f.path, f.size)).collect())
        .unwrap_or_default();
    all.extend(folders.iter().map(|(p, s)| (p.clone(), *s)));
    let snap = Snapshot {
        at,
        folders: top(&all),
    };
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&snap)?)?;
    fs::rename(&tmp, &file)?;
    let mut files = list(dir);
    while files.len() > KEEP {
        let _ = fs::remove_file(files.remove(0));
    }
    Ok(())
}

fn read(p: &Path) -> Option<Snapshot> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

/// Scan files, oldest first.
fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    v.sort();
    v
}

/// Every saved scan, oldest first.
pub fn load_from(dir: &Path) -> Vec<Snapshot> {
    list(dir).iter().filter_map(|p| read(p)).collect()
}

pub fn load() -> Vec<Snapshot> {
    dir().map(|d| load_from(&d)).unwrap_or_default()
}

/// Folders in both scans whose size changed, biggest change first.
/// Folders in only one of them (outside its top list) are left out, since
/// their size then is unknown.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Change> {
    let before: HashMap<&Path, u64> = old
        .folders
        .iter()
        .map(|f| (f.path.as_path(), f.size))
        .collect();
    let mut v: Vec<Change> = new
        .folders
        .iter()
        .filter_map(|f| {
            let b = *before.get(f.path.as_path())?;
            (b != f.size).then(|| Change {
                path: f.path.clone(),
                before: b,
                after: f.size,
                change: f.size as i64 - b as i64,
            })
        })
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.change.unsigned_abs()));
    v
}

/// Drop a folder when one folder inside it accounts for (almost) all of its
/// change, so "~/code/app" and "~/code/app/target" aren't both listed.
pub fn collapse(changes: Vec<Change>) -> Vec<Change> {
    changes
        .iter()
        .filter(|c| {
            !changes.iter().any(|d| {
                d.path != c.path
                    && d.path.starts_with(&c.path)
                    && d.change.signum() == c.change.signum()
                    && d.change.unsigned_abs() * 10 >= c.change.unsigned_abs() * 9
            })
        })
        .cloned()
        .collect()
}

/// The newest scan, and the newest one at least `days` older than it (else
/// the oldest one). None with fewer than two scans.
pub fn pick(snaps: &[Snapshot], days: u64) -> Option<(&Snapshot, &Snapshot)> {
    let (to, rest) = snaps.split_last()?;
    let cutoff = to.at.saturating_sub(days * 86_400);
    let from = rest
        .iter()
        .rev()
        .find(|s| s.at <= cutoff)
        .or_else(|| rest.first())?;
    Some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(at: u64, f: &[(&str, u64)]) -> Snapshot {
        Snapshot {
            at,
            folders: f
                .iter()
                .map(|(p, s)| Folder {
                    path: PathBuf::from(p),
                    size: *s,
                })
                .collect(),
        }
    }

    #[test]
    fn diff_of_two_scans() {
        let a = snap(
            0,
            &[("/c/a", 100), ("/c/b", 500), ("/c/gone", 9), ("/c/same", 5)],
        );
        let b = snap(
            9,
            &[("/c/a", 400), ("/c/b", 300), ("/c/new", 50), ("/c/same", 5)],
        );
        let d = diff(&a, &b);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].path, PathBuf::from("/c/a"));
        assert_eq!(d[0].change, 300);
        assert_eq!(d[1].change, -200);
    }

    #[test]
    fn a_folder_explained_by_its_child_is_dropped() {
        let a = snap(
            0,
            &[
                ("/c/app", 100),
                ("/c/app/target", 50),
                ("/c/other", 10),
                ("/c/other/x", 5),
            ],
        );
        let b = snap(
            9,
            &[
                ("/c/app", 400),
                ("/c/app/target", 345),
                ("/c/other", 110),
                ("/c/other/x", 15),
            ],
        );
        let paths: Vec<PathBuf> = collapse(diff(&a, &b)).into_iter().map(|c| c.path).collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/c/app/target"),
                PathBuf::from("/c/other"),
                PathBuf::from("/c/other/x")
            ]
        );
    }

    #[test]
    fn picks_a_week_back_or_the_oldest() {
        let day = 86_400;
        let s = vec![snap(0, &[]), snap(3 * day, &[]), snap(10 * day, &[])];
        let (from, to) = pick(&s, 7).unwrap();
        assert_eq!((from.at, to.at), (3 * day, 10 * day));
        let (from, _) = pick(&s, 30).unwrap();
        assert_eq!(from.at, 0);
        assert!(pick(&s[..1], 7).is_none());
    }

    #[test]
    fn saves_merges_and_keeps_twelve() {
        let d = std::env::temp_dir().join(format!("diskdiet-scans-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let day = 86_400;
        for i in 0..14u64 {
            let m: HashMap<PathBuf, u64> = [(PathBuf::from("/x"), i)].into();
            save_to(&d, &m, 1_700_000_000 + i * day).unwrap();
        }
        let m: HashMap<PathBuf, u64> = [(PathBuf::from("/y"), 7)].into();
        save_to(&d, &m, 1_700_000_000 + 13 * day + 60).unwrap();
        let all = load_from(&d);
        assert_eq!(all.len(), KEEP);
        assert_eq!(all.last().unwrap().folders.len(), 2);
        fs::remove_dir_all(d).unwrap();
    }
}
