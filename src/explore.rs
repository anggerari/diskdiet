//! "What's big" map: list a folder's children with their sizes and lay them
//! out as a squarified treemap. Read-only; nothing here deletes anything.

use std::fs;
use std::path::{Path, PathBuf};

use crate::util::dir_size;

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Bytes on disk.
    pub size: u64,
}

/// The direct children of `dir`, not measured yet (size 0). Symlinks are
/// left out: they point elsewhere and would be counted twice.
pub fn list(dir: &Path) -> Vec<Entry> {
    let mut out: Vec<Entry> = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            (!ft.is_symlink()).then(|| Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.path(),
                is_dir: ft.is_dir(),
                size: 0,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Bytes on disk for one entry (a whole folder tree for folders).
pub fn measure(e: &Entry) -> u64 {
    dir_size(&e.path)
}

/// Biggest first, empty ones dropped.
pub fn sort(entries: &mut Vec<Entry>) {
    entries.retain(|e| e.size > 0);
    entries.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
}

/// The direct children of `dir`, measured, biggest first. Call this from a
/// background thread.
pub fn children(dir: &Path) -> Vec<Entry> {
    use rayon::prelude::*;
    let mut out: Vec<Entry> = list(dir)
        .into_par_iter()
        .map(|mut e| {
            e.size = measure(&e);
            e
        })
        .collect();
    sort(&mut out);
    out
}

/// An axis-aligned box: x, y, width, height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Tile {
    pub fn area(&self) -> f64 {
        self.w * self.h
    }
}

fn worst(row: &[f64], side: f64) -> f64 {
    let sum: f64 = row.iter().sum();
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let (min, max) = row.iter().fold((f64::INFINITY, 0.0_f64), |(lo, hi), &a| {
        (lo.min(a), hi.max(a))
    });
    let s2 = side * side;
    let sum2 = sum * sum;
    (s2 * max / sum2).max(sum2 / (s2 * min))
}

/// Lay out `sizes` (biggest first works best) inside `area` as a squarified
/// treemap. Returns one tile per size, in the same order. Tiles cover the
/// area exactly and never overlap. Zero sizes get empty tiles.
pub fn squarify(sizes: &[u64], area: Tile) -> Vec<Tile> {
    let mut out = vec![
        Tile {
            x: area.x,
            y: area.y,
            w: 0.0,
            h: 0.0
        };
        sizes.len()
    ];
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    if total <= 0.0 || area.area() <= 0.0 {
        return out;
    }
    let scale = area.area() / total;
    let idx: Vec<usize> = (0..sizes.len()).filter(|&i| sizes[i] > 0).collect();
    let areas: Vec<f64> = idx.iter().map(|&i| sizes[i] as f64 * scale).collect();

    let mut free = area;
    let mut start = 0;
    while start < areas.len() {
        let side = free.w.min(free.h);
        let mut end = start + 1;
        while end < areas.len()
            && worst(&areas[start..=end], side) <= worst(&areas[start..end], side)
        {
            end += 1;
        }
        let last = end == areas.len();
        let row = &areas[start..end];
        let sum: f64 = row.iter().sum();
        if free.w >= free.h {
            // Column on the left.
            let w = if last { free.w } else { sum / free.h };
            let mut y = free.y;
            for (k, a) in row.iter().enumerate() {
                let h = if k + 1 == row.len() {
                    free.y + free.h - y
                } else {
                    a / w
                };
                out[idx[start + k]] = Tile { x: free.x, y, w, h };
                y += h;
            }
            free = Tile {
                x: free.x + w,
                y: free.y,
                w: free.w - w,
                h: free.h,
            };
        } else {
            // Row on top.
            let h = if last { free.h } else { sum / free.w };
            let mut x = free.x;
            for (k, a) in row.iter().enumerate() {
                let w = if k + 1 == row.len() {
                    free.x + free.w - x
                } else {
                    a / h
                };
                out[idx[start + k]] = Tile { x, y: free.y, w, h };
                x += w;
            }
            free = Tile {
                x: free.x,
                y: free.y + h,
                w: free.w,
                h: free.h - h,
            };
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Tile = Tile {
        x: 10.0,
        y: 20.0,
        w: 600.0,
        h: 400.0,
    };

    fn overlap(a: &Tile, b: &Tile) -> f64 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    }

    fn check(sizes: &[u64]) {
        let tiles = squarify(sizes, AREA);
        assert_eq!(tiles.len(), sizes.len());
        let total: u64 = sizes.iter().sum();
        let covered: f64 = tiles.iter().map(Tile::area).sum();
        assert!(
            (covered - AREA.area()).abs() < 1e-6,
            "covers the area exactly"
        );
        for (t, &s) in tiles.iter().zip(sizes) {
            assert!(t.w >= 0.0 && t.h >= 0.0);
            assert!(t.x >= AREA.x - 1e-9 && t.y >= AREA.y - 1e-9);
            assert!(t.x + t.w <= AREA.x + AREA.w + 1e-6);
            assert!(t.y + t.h <= AREA.y + AREA.h + 1e-6);
            let want = s as f64 / total as f64 * AREA.area();
            assert!(
                (t.area() - want).abs() < 1e-6 * AREA.area(),
                "area is proportional"
            );
        }
        for i in 0..tiles.len() {
            for j in i + 1..tiles.len() {
                assert!(
                    overlap(&tiles[i], &tiles[j]) < 1e-6,
                    "tiles {i} and {j} overlap"
                );
            }
        }
    }

    #[test]
    fn fills_without_overlap() {
        check(&[600, 300, 200, 100, 50, 30, 20, 5, 1]);
        check(&[1]);
        check(&[5, 5, 5, 5]);
        check(&[1_000_000, 1, 1, 1]);
        check(&[40, 0, 30, 0, 10]);
    }

    #[test]
    fn nothing_to_draw() {
        let t = squarify(&[0, 0], AREA);
        assert!(t.iter().all(|t| t.area() == 0.0));
        assert!(squarify(&[], AREA).is_empty());
    }

    #[test]
    fn lists_children_biggest_first() {
        let d = std::env::temp_dir().join(format!("diskdiet-explore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("big")).unwrap();
        fs::write(d.join("big/a"), vec![1u8; 100_000]).unwrap();
        fs::write(d.join("small.txt"), vec![1u8; 10]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("big"), d.join("link")).unwrap();
        let c = children(&d);
        let names: Vec<&str> = c.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["big", "small.txt"]);
        assert!(c[0].is_dir && !c[1].is_dir);
        fs::remove_dir_all(d).unwrap();
    }
}
