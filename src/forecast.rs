//! Free space over time, and a guess at when the disk runs low.
//!
//! Samples live in `space.jsonl` in the user data folder, one JSON object
//! per line. They're added when the app opens, after a scan, and by the
//! menu bar icon.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::util::now_secs;

const DAY: f64 = 86_400.0;
/// Bigger jumps up are cleanups, not the normal trend.
const CLEANUP_JUMP: i64 = 500 * 1024 * 1024;
/// Samples without category sizes closer together than this are skipped.
const MIN_GAP: u64 = 3600;
const MAX_LINES: usize = 4000;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// Unix seconds.
    pub at: u64,
    pub free: u64,
    pub total: u64,
    /// Reclaimable bytes per category, when this sample came from a scan.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by: BTreeMap<String, u64>,
}

pub fn path() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("diskdiet/space.jsonl"))
}

pub fn parse(text: &str) -> Vec<Sample> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn load() -> Vec<Sample> {
    path()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|t| parse(&t))
        .unwrap_or_default()
}

/// Add a sample of the home disk's free space. Without `by`, nothing is
/// written if the last sample is less than an hour old.
pub fn record(by: BTreeMap<String, u64>) {
    let Some(home) = dirs::home_dir() else { return };
    let Some((total, free)) = crate::util::disk_space(&home) else {
        return;
    };
    let Some(p) = path() else { return };
    let mut samples = load();
    let at = now_secs();
    if by.is_empty()
        && samples
            .last()
            .is_some_and(|s| at.saturating_sub(s.at) < MIN_GAP)
    {
        return;
    }
    let s = Sample {
        at,
        free,
        total,
        by,
    };
    let _ = fs::create_dir_all(p.parent().unwrap());
    if samples.len() >= MAX_LINES {
        samples.drain(..samples.len() - MAX_LINES / 2);
        samples.push(s);
        let text: String = samples
            .iter()
            .filter_map(|s| serde_json::to_string(s).ok())
            .map(|l| l + "\n")
            .collect();
        let _ = fs::write(&p, text);
    } else if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        if let Ok(l) = serde_json::to_string(&s) {
            let _ = writeln!(f, "{l}");
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    /// Bytes used per day (negative when space is growing back).
    pub per_day: f64,
    /// Days until free space drops below the threshold, when it's shrinking.
    pub days_left: Option<f64>,
}

/// The last `days` of samples.
pub fn recent(samples: &[Sample], days: u64, now: u64) -> Vec<Sample> {
    let from = now.saturating_sub(days * 86_400);
    samples.iter().filter(|s| s.at >= from).cloned().collect()
}

/// Least-squares trend of free space, with cleanups taken out so they don't
/// hide how fast space fills up. Needs samples spanning at least two days.
pub fn forecast(samples: &[Sample], threshold: u64) -> Option<Forecast> {
    if samples.len() < 3 {
        return None;
    }
    let span = samples.last()?.at.saturating_sub(samples.first()?.at);
    if (span as f64) < 2.0 * DAY {
        return None;
    }
    // Free space as if no cleanup had happened: a cleanup step counts as an
    // ordinary step (the average of the others, per second).
    let steps: Vec<(i64, u64)> = samples
        .windows(2)
        .map(|w| (w[1].free as i64 - w[0].free as i64, w[1].at - w[0].at))
        .collect();
    let (sum, secs) = steps
        .iter()
        .filter(|(d, _)| *d < CLEANUP_JUMP)
        .fold((0i64, 0u64), |(a, b), (d, t)| (a + d, b + t));
    let rate = if secs > 0 {
        sum as f64 / secs as f64
    } else {
        0.0
    };
    let mut adj = Vec::with_capacity(samples.len());
    let mut level = samples[0].free as f64;
    adj.push(level);
    for &(d, t) in &steps {
        level += if d < CLEANUP_JUMP {
            d as f64
        } else {
            rate * t as f64
        };
        adj.push(level);
    }
    let t0 = samples[0].at as f64;
    let xs: Vec<f64> = samples.iter().map(|s| (s.at as f64 - t0) / DAY).collect();
    let ys = adj;
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    if sxx <= 0.0 {
        return None;
    }
    let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    let slope = sxy / sxx; // bytes per day
    let per_day = -slope;
    let free_now = samples.last()?.free as f64;
    let days_left = (per_day > 0.0).then(|| ((free_now - threshold as f64) / per_day).max(0.0));
    Some(Forecast { per_day, days_left })
}

/// How much each category grew between the scan closest to `days` ago and
/// the latest scan, biggest growth first. Only growth is listed.
pub fn growth(samples: &[Sample], days: u64) -> Vec<(String, u64)> {
    let scans: Vec<&Sample> = samples.iter().filter(|s| !s.by.is_empty()).collect();
    let Some(last) = scans.last() else {
        return Vec::new();
    };
    let target = last.at.saturating_sub(days * 86_400);
    let Some(then) = scans
        .iter()
        .filter(|s| s.at < last.at && s.at.abs_diff(last.at) >= 86_400)
        .min_by_key(|s| s.at.abs_diff(target))
    else {
        return Vec::new();
    };
    let mut out: Vec<(String, u64)> = last
        .by
        .iter()
        .filter_map(|(k, &now)| {
            let before = then.by.get(k).copied().unwrap_or(0);
            (now > before).then(|| (k.clone(), now - before))
        })
        .collect();
    out.sort_by_key(|(_, g)| std::cmp::Reverse(*g));
    out
}

/// "about 3 weeks", "about 5 days".
pub fn describe_days(d: f64) -> String {
    let d = d.round() as u64;
    match d {
        0 => "today".into(),
        1 => "about a day".into(),
        2..=13 => format!("about {d} days"),
        14..=59 => format!("about {} weeks", (d + 3) / 7),
        _ => format!("about {} months", (d + 15) / 30),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn s(day: u64, free_gb: f64) -> Sample {
        Sample {
            at: 1_000_000 + day * 86_400,
            free: (free_gb * GB as f64) as u64,
            total: 500 * GB,
            by: BTreeMap::new(),
        }
    }

    #[test]
    fn steady_use() {
        // 1 GB a day, 30 GB free, alert at 20 GB → about 10 days.
        let v: Vec<Sample> = (0..10).map(|d| s(d, 39.0 - d as f64)).collect();
        let f = forecast(&v, 20 * GB).unwrap();
        assert!((f.per_day / GB as f64 - 1.0).abs() < 1e-6);
        assert!((f.days_left.unwrap() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn cleanups_dont_hide_the_trend() {
        let mut v: Vec<Sample> = (0..5).map(|d| s(d, 30.0 - d as f64)).collect();
        v.extend((5..10).map(|d| s(d, 60.0 - d as f64))); // freed 30 GB on day 5
        let f = forecast(&v, 20 * GB).unwrap();
        assert!((f.per_day / GB as f64 - 1.0).abs() < 0.01);
    }

    #[test]
    fn not_enough_data_or_growing() {
        assert!(forecast(&[s(0, 10.0), s(1, 9.0)], 0).is_none());
        assert!(forecast(&[s(0, 10.0), s(0, 9.0), s(1, 8.0)], 0).is_none());
        let up: Vec<Sample> = (0..5).map(|d| s(d, 10.0 + d as f64 * 0.1)).collect();
        assert_eq!(forecast(&up, 0).unwrap().days_left, None);
    }

    #[test]
    fn growth_by_category() {
        let mut a = s(0, 10.0);
        a.by = [("Caches".into(), 5 * GB), ("Docker".into(), 9 * GB)].into();
        let mut b = s(7, 8.0);
        b.by = [
            ("Caches".into(), 8 * GB),
            ("Docker".into(), 4 * GB),
            ("AI".into(), GB),
        ]
        .into();
        let g = growth(&[a, s(3, 9.0), b], 7);
        assert_eq!(g, vec![("Caches".into(), 3 * GB), ("AI".into(), GB)]);
    }

    #[test]
    fn round_trip_and_words() {
        let v = vec![s(0, 1.0), s(1, 2.0)];
        let text: String = v
            .iter()
            .map(|s| serde_json::to_string(s).unwrap() + "\n")
            .collect();
        assert_eq!(parse(&(text + "garbage\n")), v);
        assert_eq!(describe_days(20.0), "about 3 weeks");
        assert_eq!(describe_days(5.0), "about 5 days");
    }
}
