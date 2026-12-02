//! Disk Diet desktop app (beta).
//!
//! A native window on top of the same engine as the CLI. Design rules: look
//! like a system utility; neutral colors that follow the OS theme; color only
//! where it carries meaning (one accent, red for destructive, amber for
//! warnings, small ecosystem badges).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod icons;
mod theme;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Layout, Modifiers, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};

use diskdiet::config::{self, Config};
use diskdiet::docker::{Kind as DockerKind, Tier};
use diskdiet::engine::{self, Category, DeleteOptions, Item, Options, Outcome, What};
use diskdiet::util::{disk_space, expand_tilde, has_command, human_bytes, now_secs, pretty_path};
use diskdiet::{stats, undo, VERSION};
use icons::Icon;
use theme::Palette;

/// "Clean up" sections; Everything shows these.
const CATEGORIES: [Category; 5] = [
    Category::Project,
    Category::Cache,
    Category::Ai,
    Category::Docker,
    Category::Big,
];

/// "Find" sections: looked at on request, never selected for you.
const FIND: [Category; 5] = [
    Category::Dupes,
    Category::Apps,
    Category::Personal,
    Category::Vms,
    Category::Files,
];

/// Order of `App::include`.
const INCLUDE: [Category; 10] = [
    Category::Project,
    Category::Cache,
    Category::Ai,
    Category::Docker,
    Category::Big,
    Category::Dupes,
    Category::Apps,
    Category::Personal,
    Category::Vms,
    Category::Files,
];

fn include_index(c: Category) -> usize {
    INCLUDE.iter().position(|&x| x == c).unwrap_or(0)
}

fn main() -> eframe::Result {
    diskdiet::util::augment_path();
    // Before the app finishes launching, so a click that launched it counts.
    diskdiet::notify::listen_for_clicks();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Disk Diet")
            .with_app_id("diskdiet")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon-256.png"))
                    .unwrap_or_default(),
            )
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([860.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Disk Diet",
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx);
            // Dev snapshots of the Find sections.
            if std::env::var_os("DISKDIET_SNAPSHOT_FIND").is_some() {
                app.include[include_index(Category::Dupes)] = true;
                app.include[include_index(Category::Personal)] = true;
                app.include[include_index(Category::Vms)] = true;
                app.include[include_index(Category::Files)] = true;
                app.installers = true;
                app.screenshots = true;
                app.similar = true;
            }
            app.start_update_check(&cc.egui_ctx);
            // `diskdiet-gui --scan [folders...]` starts scanning right away.
            let args: Vec<String> = std::env::args().skip(1).collect();
            if args.first().map(String::as_str) == Some("--scan") {
                if args.len() > 1 {
                    app.paths = args[1..]
                        .iter()
                        .map(|a| pretty_path(Path::new(a), &app.home))
                        .collect();
                }
                app.start_scan(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

// ───────────────────────────── data ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Cleanup(Option<Category>),
    Explore,
    Stats,
    Report,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Scan,
    Automatic,
    Rules,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Neutral,
    Ok,
    Warn,
    Accent,
}

enum Chip {
    Mono(String, Color32),
    Glyph(Icon, Color32),
}

impl Chip {
    fn color(&self) -> Color32 {
        match self {
            Chip::Mono(_, c) | Chip::Glyph(_, c) => *c,
        }
    }
}

/// Pre-rendered strings for one item so the table doesn't allocate per frame.
struct RowView {
    category: Category,
    kind: String,
    type_label: String,
    chip: Chip,
    name: String,
    detail: String,
    age: String,
    age_days: Option<u64>,
    size: u64,
    size_label: String,
    pills: Vec<(String, Tone)>,
    warn: bool,
    reveal: Option<PathBuf>,
    haystack: String,
    /// Shown only: diskdiet can't remove it (needs sudo, or it's your data).
    locked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Size,
    Name,
    Age,
}

enum Line {
    Group(Category),
    Folder {
        key: PathBuf,
        label: String,
        depth: usize,
        members: Vec<usize>,
    },
    /// `leaf`: the row sits inside its project's folder, so show the
    /// artifact's own name (node_modules, .next) instead of the project name.
    Item {
        i: usize,
        depth: usize,
        leaf: bool,
    },
}

/// Folder tree for the Projects view.
#[derive(Default)]
struct Node {
    children: BTreeMap<String, Node>,
    items: Vec<usize>,
}

impl Node {
    fn collect(&self, out: &mut Vec<usize>) {
        out.extend(&self.items);
        for c in self.children.values() {
            c.collect(out);
        }
    }
}

fn common_ancestor<'a>(mut dirs: impl Iterator<Item = &'a Path>) -> Option<PathBuf> {
    let mut acc = dirs.next()?.to_path_buf();
    for d in dirs {
        while !d.starts_with(&acc) {
            if !acc.pop() {
                return Some(PathBuf::new());
            }
        }
    }
    Some(acc)
}

#[derive(PartialEq)]
enum Phase {
    Idle,
    Scanning,
    Deleting,
}

#[derive(Default)]
struct Shared {
    message: String,
    scan: Option<engine::Scan>,
    progress: (usize, usize),
    done: Option<Finished>,
    restored: Option<Result<undo::Restored, String>>,
    /// "Archive instead of deleting": the rows it covered and the outcome.
    archived: Option<(Vec<usize>, Result<String, String>)>,
    update: Option<String>,
    /// Explore view: folder -> children measured so far, and whether done.
    explore: std::collections::HashMap<PathBuf, (Vec<diskdiet::explore::Entry>, bool)>,
}

struct Finished {
    outcome: Outcome,
    removed: Vec<usize>,
    before: Option<u64>,
}

struct Toast {
    ok: bool,
    title: String,
    body: String,
    errors: Vec<String>,
    /// Id of a clean the toast offers to undo.
    undo: Option<u64>,
    /// A "Never show this again" the toast offers to take back: (key, value).
    unhide: Option<(String, String)>,
}

struct App {
    home: PathBuf,
    cfg: Config,
    // settings
    paths: Vec<String>,
    new_path: String,
    include: [bool; 10],
    /// Duplicates: also similar photos.
    similar: bool,
    similar_distance: u32,
    vm_days: u32,
    /// Old files: which finders (saved as `installers` / `screenshots`).
    installers: bool,
    screenshots: bool,
    shot_days: u32,
    archive_dir: String,
    /// Folders that grew since about a week ago.
    grew: Vec<diskdiet::diff::Change>,
    older_days: u32,
    min_mb: u32,
    git: bool,
    trash: bool,
    smart: bool,
    settings_note: Option<(String, bool)>,
    // results
    items: Arc<Vec<Item>>,
    rows: Vec<RowView>,
    selected: Vec<bool>,
    gone: Vec<bool>,
    scanned: bool,
    warnings: Vec<String>,
    docker_disk: Option<diskdiet::docker::DiskFile>,
    /// Personal folders couldn't be read: Full Disk Access is missing.
    needs_access: bool,
    /// Free-space history, for the forecast.
    space: Vec<diskdiet::forecast::Sample>,
    settings_tab: SettingsTab,
    report_html: bool,
    report_anon: bool,
    report_note: Option<(String, bool)>,
    // explore
    explore_dir: PathBuf,
    // automatic cleanup settings
    auto: AutoSettings,
    // view state
    view: View,
    kind_filter: Option<String>,
    /// Show only selected items that carry a warning.
    review_only: bool,
    search: String,
    focus_search: bool,
    sort: (SortKey, bool),
    collapsed: HashSet<Category>,
    /// Projects view: group rows into a collapsible folder tree.
    folder_mode: bool,
    folder_open: std::collections::HashMap<PathBuf, bool>,
    /// Set by "Expand all" / "Collapse all"; otherwise only the top level is open.
    folder_default: Option<bool>,
    pending: Option<Vec<usize>>,
    toast: Option<Toast>,
    // background work
    phase: Phase,
    shared: Arc<Mutex<Shared>>,
    scan_started: Instant,
    // info
    disk: Option<(u64, u64)>,
    stats: stats::Stats,
    /// Newest clean that can still be put back from the Trash.
    last_undo: Option<undo::Clean>,
    /// Tag of a newer release, if the daily check found one.
    update: Option<String>,
    update_check: bool,
    /// Never opened before: show the welcome guide instead of the plain start screen.
    first_run: bool,
    /// Dev only: `DISKDIET_SNAPSHOT=out.bmp` saves a screenshot after the
    /// first scan and quits (used to make README images).
    snapshot: Option<(PathBuf, u32)>,
}

/// Settings → Automatic cleanup, as shown in the form.
#[derive(Clone, PartialEq)]
struct AutoSettings {
    on: bool,
    /// Days between runs: 1, 7 or 30.
    every_days: u64,
    older_days: u32,
    docker: bool,
    trash: bool,
    /// Low-space alert below this many GB; 0 = off.
    alert_gb: u32,
    notify: bool,
    /// Clean when the disk will be full within this many days; 0 = off.
    before_full_days: u32,
}

impl AutoSettings {
    /// Read what's installed now.
    fn load(home: &Path, cfg: &Config) -> Self {
        let notify = cfg.notify_after_clean.unwrap_or(true);
        let before_full_days = cfg
            .clean_before_full
            .as_deref()
            .and_then(|s| diskdiet::util::parse_duration(s).ok())
            .map(|d| (d.as_secs() / 86_400) as u32)
            .unwrap_or(0);
        let alert_gb = diskdiet::service::read(home, "alert")
            .and_then(|j| {
                let i = j.args.iter().position(|a| a == "--below")?;
                diskdiet::util::parse_size(j.args.get(i + 1)?).ok()
            })
            .map(|b| (b / (1024 * 1024 * 1024)) as u32)
            .unwrap_or(0);
        match diskdiet::service::read(home, "clean")
            .and_then(|j| diskdiet::service::CleanPlan::from_args(&j.args, j.every))
        {
            Some(plan) => AutoSettings {
                on: true,
                every_days: (plan.every.as_secs() / 86_400).max(1),
                older_days: diskdiet::util::parse_duration(&plan.older_than)
                    .map(|d| (d.as_secs() / 86_400) as u32)
                    .unwrap_or(14),
                docker: plan.docker,
                trash: plan.trash,
                alert_gb,
                notify,
                before_full_days,
            },
            None => AutoSettings {
                on: false,
                every_days: 7,
                older_days: 14,
                docker: false,
                trash: cfg.trash,
                alert_gb,
                notify,
                before_full_days,
            },
        }
    }
}

// ───────────────────────────── helpers ─────────────────────────────

fn age_words(days: u64) -> String {
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        d if d < 30 => format!("{d} days ago"),
        d if d < 60 => "1 month ago".into(),
        d if d < 365 => format!("{} months ago", d / 30),
        d if d < 730 => "1 year ago".into(),
        d => format!("{} years ago", d / 365),
    }
}

/// Docker's compact ages ("26h", "2w", "3mo") as words.
fn docker_age(s: &str) -> (String, Option<u64>) {
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let Ok(n) = n.parse::<u64>() else {
        return (s.to_string(), None);
    };
    let days = match unit {
        "m" | "h" => 0,
        "d" => n,
        "w" => n * 7,
        "mo" => n * 30,
        "y" => n * 365,
        _ => return (s.to_string(), None),
    };
    let words = match unit {
        "m" => format!("{n} min ago"),
        "h" => format!("{n} hours ago"),
        _ => age_words(days),
    };
    (words, Some(days))
}

fn describe(item: &Item, home: &Path, smart: bool) -> RowView {
    let mut pills = Vec::new();
    let (name, detail, type_label, chip, reveal) = match &item.what {
        What::Artifact {
            path, kind, git, ..
        } => {
            if let Some(g) = git {
                if g.dirty {
                    pills.push(("uncommitted".to_string(), Tone::Warn));
                }
                if g.worktree && g.merged {
                    pills.push(("merged worktree".to_string(), Tone::Ok));
                } else if g.worktree {
                    pills.push(("worktree".to_string(), Tone::Neutral));
                }
            }
            let project = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                project,
                pretty_path(path, home),
                kind.clone(),
                Chip::Mono(theme::monogram(kind), theme::kind_color(kind)),
                Some(path.clone()),
            )
        }
        What::Cache { def, paths } => {
            if let Some(cmd) = def.smart {
                if smart && has_command(cmd[0]) {
                    pills.push(("smart prune".to_string(), Tone::Accent));
                }
            }
            (
                def.name.to_string(),
                paths
                    .iter()
                    .map(|p| pretty_path(p, home))
                    .collect::<Vec<_>>()
                    .join(", "),
                "Cache".to_string(),
                Chip::Glyph(Icon::Layers, theme::CACHE_SLATE),
                paths.first().cloned(),
            )
        }
        What::Docker(o) => {
            let mut parts = o.label.split(" · ");
            let name = parts.next().unwrap_or_default().to_string();
            match o.tier {
                Tier::Unused => pills.push(("unused".to_string(), Tone::Neutral)),
                Tier::InUse => pills.push(("in use".to_string(), Tone::Neutral)),
                Tier::Volume => pills.push(("may hold data".to_string(), Tone::Warn)),
                Tier::Safe if o.kind == DockerKind::Image => {
                    pills.push(("dangling".to_string(), Tone::Neutral))
                }
                Tier::Safe => {}
            }
            let detail = parts
                .filter(|r| {
                    !r.starts_with("unused")
                        && !r.starts_with("used by")
                        && !r.starts_with("may hold")
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let type_label = match o.kind {
                DockerKind::Image => "Image",
                DockerKind::Container => "Container",
                DockerKind::Volume => "Volume",
                DockerKind::BuildCache => "Build cache",
            };
            (
                name,
                if detail.is_empty() {
                    "Docker".into()
                } else {
                    detail
                },
                type_label.to_string(),
                Chip::Glyph(Icon::Cube, theme::DOCKER_BLUE),
                None,
            )
        }
        What::Extra(e) => {
            if let Some(w) = &e.warn {
                pills.push((w.clone(), Tone::Warn));
            }
            use diskdiet::extras::Group;
            if e.report_only() {
                pills.push(("shown only".to_string(), Tone::Neutral));
            }
            let (icon, color) = match e.group {
                Group::Dev => match e.tool {
                    "nvm" | "fnm" | "pyenv" | "rustup" | "goenv" | "gvm" | "SDKMAN!" => {
                        (Icon::Wrench, theme::CACHE_SLATE)
                    }
                    "Logs" | "Crash reports" | "journald" => (Icon::Scroll, theme::CACHE_SLATE),
                    _ => (Icon::Layers, theme::CACHE_SLATE),
                },
                Group::Git => (Icon::Folder, theme::kind_color("git")),
                Group::Dupe if e.tool == "Similar photo" => (Icon::Photo, theme::FILE_TAN),
                Group::Dupe => (Icon::Copy, theme::FILE_TAN),
                Group::App => (Icon::App, theme::DOCKER_BLUE),
                Group::Personal => (Icon::Person, theme::FILE_TAN),
                Group::Model | Group::Tool => (Icon::Sparkle, theme::AI_VIOLET),
                Group::Vm => (Icon::Monitor, theme::DOCKER_BLUE),
                Group::Files if e.tool == "Installer" => (Icon::Package, theme::FILE_TAN),
                Group::Files => (Icon::Camera, theme::FILE_TAN),
            };
            let plain = matches!(
                e.group,
                Group::Dev | Group::Git | Group::Dupe | Group::App | Group::Vm | Group::Files
            );
            (
                if plain || e.group == Group::Personal {
                    e.name.clone()
                } else {
                    format!("{} · {}", e.tool, e.name)
                },
                e.detail.clone(),
                if plain || e.group == Group::Personal {
                    e.tool.to_string()
                } else {
                    e.kind_label()
                },
                Chip::Glyph(icon, color),
                e.reveal.clone(),
            )
        }
        What::Big { path, kind, .. } => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let parent = path
                .parent()
                .map(|p| pretty_path(p, home))
                .unwrap_or_default();
            let mut t = kind.to_string();
            if let Some(f) = t.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            (
                name,
                parent,
                t,
                Chip::Glyph(Icon::File, theme::FILE_TAN),
                Some(path.clone()),
            )
        }
    };
    let (age, age_days) = match &item.what {
        What::Docker(o) => docker_age(&o.age),
        What::Cache { .. } => ("—".to_string(), None),
        _ => match item.age_days() {
            Some(d) => (age_words(d), Some(d)),
            None => ("—".to_string(), None),
        },
    };
    let warn = pills.iter().any(|(_, t)| *t == Tone::Warn);
    let kind = match &item.what {
        What::Artifact { kind, .. } => kind.clone(),
        _ => type_label.clone(),
    };
    let locked = matches!(&item.what, What::Extra(e) if e.report_only());
    RowView {
        locked,
        category: item.category(),
        haystack: format!("{name} {detail} {type_label}").to_lowercase(),
        kind,
        type_label,
        chip,
        name,
        detail,
        age,
        age_days,
        size: item.size,
        size_label: if item.size == 0 && matches!(item.what, What::Extra(_)) {
            "?".into()
        } else {
            human_bytes(item.size)
        },
        pills,
        warn,
        reveal,
    }
}

fn category_icon(c: Option<Category>) -> Icon {
    match c {
        None => Icon::Grid,
        Some(Category::Project) => Icon::Folder,
        Some(Category::Cache) => Icon::Layers,
        Some(Category::Docker) => Icon::Cube,
        Some(Category::Big) => Icon::File,
        Some(Category::Ai) => Icon::Sparkle,
        Some(Category::Dupes) => Icon::Copy,
        Some(Category::Apps) => Icon::App,
        Some(Category::Personal) => Icon::Person,
        Some(Category::Vms) => Icon::Monitor,
        Some(Category::Files) => Icon::Camera,
    }
}

fn pick_folder() -> Option<String> {
    #[cfg(target_os = "macos")]
    let out = Command::new("osascript")
        .args([
            "-e",
            "POSIX path of (choose folder with prompt \"Choose a folder to scan\")",
        ])
        .output()
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let out = Command::new("zenity")
        .args([
            "--file-selection",
            "--directory",
            "--title=Choose a folder to scan",
        ])
        .output()
        .ok()?;
    out.status.success().then(|| {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.len() > 1 {
            s.trim_end_matches('/').to_string()
        } else {
            s
        }
    })
}

fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(not(target_os = "macos"))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn welcomed_marker() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("diskdiet/welcomed"))
}

/// Nobody has used Disk Diet here yet (no marker, no config, no cleanups).
fn is_first_run(home: &Path) -> bool {
    welcomed_marker().is_some_and(|m| !m.exists())
        && !config::path(home).exists()
        && stats::load().runs == 0
}

fn mark_welcomed() {
    if let Some(m) = welcomed_marker() {
        let _ = std::fs::create_dir_all(m.parent().unwrap());
        let _ = std::fs::write(m, b"");
    }
}

fn open_path(p: &Path) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg("-t").arg(p).spawn();
    #[cfg(not(target_os = "macos"))]
    let _ = Command::new("xdg-open").arg(p).spawn();
}

// ───────────────────────────── widgets ─────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Check {
    Off,
    On,
    Mixed,
}

fn paint_check(ui: &Ui, rect: Rect, state: Check, p: &Palette) {
    let r = Rect::from_center_size(rect.center(), Vec2::splat(15.0));
    let painter = ui.painter();
    match state {
        Check::Off => {
            painter.rect_stroke(r, 4.0, Stroke::new(1.2, p.faint), StrokeKind::Inside);
        }
        Check::On | Check::Mixed => {
            painter.rect_filled(r, 4.0, p.accent);
            if state == Check::On {
                icons::paint(painter, r.shrink(2.0), Icon::Check, p.on_accent);
            } else {
                painter.line_segment(
                    [
                        r.left_center() + Vec2::new(4.0, 0.0),
                        r.right_center() - Vec2::new(4.0, 0.0),
                    ],
                    Stroke::new(1.8, p.on_accent),
                );
            }
        }
    }
}

fn check_widget(ui: &mut Ui, state: Check, p: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    paint_check(ui, rect, state, p);
    resp
}

/// iOS-style switch.
fn toggle(ui: &mut Ui, on: &mut bool, p: &Palette) -> egui::Response {
    let size = Vec2::new(32.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = if *on { p.accent } else { p.border };
    ui.painter().rect_filled(rect, 9.0, bg);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    ui.painter()
        .circle_filled(Pos2::new(x, rect.center().y), 7.0, Color32::WHITE);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn pill(ui: &mut Ui, text: &str, tone: Tone, p: &Palette) {
    let color = match tone {
        Tone::Neutral => p.dim,
        Tone::Ok => p.ok,
        Tone::Warn => p.warn,
        Tone::Accent => p.accent,
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(10.5), color);
    let size = galley.size() + Vec2::new(12.0, 4.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, rect.height() / 2.0, color.gamma_multiply(0.14));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
}

fn chip(ui: &mut Ui, chip: &Chip) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
    match chip {
        Chip::Mono(text, color) => {
            ui.painter()
                .rect_filled(rect, 7.0, color.gamma_multiply(0.18));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(11.5),
                *color,
            );
        }
        Chip::Glyph(icon, color) => {
            ui.painter()
                .rect_filled(rect, 7.0, color.gamma_multiply(0.16));
            icons::paint(ui.painter(), rect.shrink(7.0), *icon, *color);
        }
    }
}

fn section_label(ui: &mut Ui, text: &str, p: &Palette) {
    ui.label(RichText::new(text).size(10.5).color(p.faint).strong());
}

fn card<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(egui::Margin::same(14))
        .show(ui, add)
        .inner
}

fn primary_button(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    fg: Color32,
    enabled: bool,
) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(fg).strong())
        .fill(if enabled {
            fill
        } else {
            fill.gamma_multiply(0.35)
        })
        .stroke(Stroke::NONE)
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, b)
}

/// Settings row: title + description on the left, a control on the right.
fn setting_row(ui: &mut Ui, p: &Palette, title: &str, desc: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 180.0).max(200.0));
            ui.label(RichText::new(title).color(p.text));
            if !desc.is_empty() {
                ui.label(RichText::new(desc).size(12.0).color(p.faint));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
    ui.add_space(8.0);
}

// ───────────────────────────── app ─────────────────────────────

impl App {
    fn new(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        let home = dirs::home_dir().unwrap_or_default();
        let cfg = Config::load(&home).unwrap_or_default();
        let opts = Options::from_config(&cfg, &home);
        let paths = if cfg.paths.is_empty() {
            vec!["~".to_string()]
        } else {
            cfg.paths.clone()
        };
        let auto = AutoSettings::load(&home, &cfg);
        let (installers, screenshots) = (cfg.installers, cfg.screenshots);
        let archive_dir = cfg.archive_dir.clone().unwrap_or_default();
        App {
            disk: disk_space(&home),
            stats: stats::load(),
            last_undo: undo::last_restorable(),
            update: None,
            update_check: cfg.update_check.unwrap_or(true),
            first_run: is_first_run(&home),
            trash: cfg.trash,
            smart: cfg.smart_caches.unwrap_or(true),
            older_days: opts
                .older_than
                .map(|d| (d.as_secs() / 86_400) as u32)
                .unwrap_or(0),
            min_mb: (opts.min_size / (1024 * 1024)) as u32,
            home,
            cfg,
            paths,
            new_path: String::new(),
            include: [
                true,
                true,
                true,
                true,
                false,
                false,
                true,
                false,
                false,
                installers || screenshots,
            ],
            similar: false,
            similar_distance: opts.similar_distance,
            vm_days: opts.vm_unused_days,
            installers,
            screenshots,
            shot_days: opts.screenshots_days,
            archive_dir,
            grew: grew_since_last_week(),
            git: true,
            settings_note: None,
            items: Arc::new(Vec::new()),
            rows: Vec::new(),
            selected: Vec::new(),
            gone: Vec::new(),
            scanned: false,
            warnings: Vec::new(),
            docker_disk: None,
            needs_access: false,
            space: {
                diskdiet::forecast::record(Default::default());
                diskdiet::forecast::load()
            },
            settings_tab: SettingsTab::General,
            report_html: true,
            report_anon: false,
            report_note: None,
            explore_dir: dirs::home_dir().unwrap_or_default(),
            auto,
            view: View::Cleanup(None),
            kind_filter: None,
            review_only: false,
            search: String::new(),
            focus_search: false,
            sort: (SortKey::Size, true),
            collapsed: HashSet::new(),
            folder_mode: true,
            folder_open: std::collections::HashMap::new(),
            folder_default: None,
            pending: None,
            toast: None,
            phase: Phase::Idle,
            shared: Arc::default(),
            scan_started: Instant::now(),
            snapshot: std::env::var_os("DISKDIET_SNAPSHOT").map(|p| (PathBuf::from(p), 0)),
        }
    }

    fn options(&self) -> Options {
        let mut o = Options::from_config(&self.cfg, &self.home);
        o.paths = self
            .paths
            .iter()
            .map(|p| expand_tilde(p, &self.home))
            .collect();
        o.older_than =
            (self.older_days > 0).then(|| Duration::from_secs(self.older_days as u64 * 86_400));
        o.min_size = self.min_mb as u64 * 1024 * 1024;
        [
            o.projects,
            o.caches,
            o.ai_models,
            o.docker,
            o.big,
            o.dupes,
            o.apps,
            o.personal,
            o.vms,
            _,
        ] = self.include;
        let files = self.include[include_index(Category::Files)];
        o.installers = files && self.installers;
        o.screenshots = files && self.screenshots;
        o.similar = o.dupes && self.similar;
        o.similar_distance = self.similar_distance;
        o.vm_unused_days = self.vm_days;
        o.screenshots_days = self.shot_days;
        o.ai_tools = o.ai_models;
        o.git = self.git;
        o
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.phase != Phase::Idle {
            return;
        }
        self.phase = Phase::Scanning;
        self.scan_started = Instant::now();
        self.toast = None;
        self.pending = None;
        let (opts, cfg, home) = (self.options(), self.cfg.clone(), self.home.clone());
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let report = |m: &str| {
                shared.lock().unwrap().message = m.to_string();
                ctx.request_repaint();
            };
            report("Scanning…");
            let scan = engine::gather(&opts, &cfg, &home, &report);
            diskdiet::diff::save(&scan.folders);
            shared.lock().unwrap().scan = Some(scan);
            ctx.request_repaint();
        });
    }

    fn start_delete(&mut self, ctx: &egui::Context, idx: Vec<usize>) {
        if idx.is_empty() || self.phase != Phase::Idle {
            return;
        }
        self.phase = Phase::Deleting;
        self.pending = None;
        let items = self.items.clone();
        let home = self.home.clone();
        let opts = DeleteOptions {
            trash: self.trash,
            smart_caches: self.smart,
        };
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        shared.lock().unwrap().progress = (0, idx.len());
        std::thread::spawn(move || {
            let before = diskdiet::util::free_space(&home);
            let refs: Vec<&Item> = idx.iter().map(|&i| &items[i]).collect();
            let mut outcome = engine::delete(&refs, &home, opts, &|done, total| {
                shared.lock().unwrap().progress = (done, total);
                ctx.request_repaint();
            });
            let _ = undo::record(std::mem::take(&mut outcome.undo), "gui");
            let _ = stats::record(
                outcome.freed,
                outcome.trashed,
                outcome.removed as u64,
                "gui",
            );
            shared.lock().unwrap().done = Some(Finished {
                outcome,
                removed: idx,
                before,
            });
            ctx.request_repaint();
        });
    }

    /// Put back a clean from the Trash, then rescan so the items show again.
    fn start_restore(&mut self, ctx: &egui::Context, id: u64) {
        if self.phase != Phase::Idle {
            return;
        }
        self.phase = Phase::Scanning;
        self.scan_started = Instant::now();
        self.toast = None;
        self.pending = None;
        let (opts, cfg, home) = (self.options(), self.cfg.clone(), self.home.clone());
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let report = |m: &str| {
                shared.lock().unwrap().message = m.to_string();
                ctx.request_repaint();
            };
            let res = undo::restore(id, &|done, total| {
                report(&format!("Putting back {done} of {total}…"))
            })
            .map_err(|e| format!("{e:#}"));
            report("Scanning…");
            let scan = engine::gather(&opts, &cfg, &home, &report);
            let mut s = shared.lock().unwrap();
            s.restored = Some(res);
            s.scan = Some(scan);
            ctx.request_repaint();
        });
    }

    fn start_update_check(&self, ctx: &egui::Context) {
        if !self.update_check || self.snapshot.is_some() {
            return;
        }
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(tag) = diskdiet::update::newer_release() {
                shared.lock().unwrap().update = Some(tag);
                ctx.request_repaint();
            }
        });
    }

    /// Pull results from worker threads.
    fn poll(&mut self) {
        let mut s = self.shared.lock().unwrap();
        if let Some(tag) = s.update.take() {
            self.update = Some(tag);
        }
        if let Some(scan) = s.scan.take() {
            self.warnings = scan.warnings;
            self.docker_disk = scan.docker_disk;
            self.needs_access = scan.needs_access;
            let mut by: BTreeMap<String, u64> = BTreeMap::new();
            for i in &scan.items {
                *by.entry(i.category().label().to_string()).or_insert(0) += i.size;
            }
            diskdiet::forecast::record(by);
            self.space = diskdiet::forecast::load();
            self.rows = scan
                .items
                .iter()
                .map(|i| describe(i, &self.home, self.smart))
                .collect();
            self.selected = scan.items.iter().map(|i| i.default_selected()).collect();
            self.gone = vec![false; scan.items.len()];
            self.items = Arc::new(scan.items);
            self.scanned = true;
            self.grew = grew_since_last_week();
            self.phase = Phase::Idle;
            self.kind_filter = None;
            self.disk = disk_space(&self.home);
        }
        if let Some((rows, res)) = s.archived.take() {
            self.toast = Some(match res {
                Ok(msg) => {
                    for i in rows {
                        self.gone[i] = true;
                        self.selected[i] = false;
                    }
                    self.last_undo = undo::last_restorable();
                    Toast {
                        ok: true,
                        title: msg,
                        body: "Undo unpacks it again.".into(),
                        errors: Vec::new(),
                        undo: self.last_undo.as_ref().map(|c| c.at),
                        unhide: None,
                    }
                }
                Err(e) => Toast {
                    ok: false,
                    title: "Couldn't archive that project".into(),
                    body: e,
                    errors: Vec::new(),
                    undo: None,
                    unhide: None,
                },
            });
        }
        if let Some(res) = s.restored.take() {
            self.last_undo = undo::last_restorable();
            self.toast = Some(match res {
                Ok(r) => Toast {
                    ok: r.skipped.is_empty(),
                    title: if r.bytes > 0 {
                        format!("Put back {} from the Trash", human_bytes(r.bytes))
                    } else {
                        format!("Put back {} item(s) from the Trash", r.restored)
                    },
                    body: if r.skipped.is_empty() {
                        String::new()
                    } else {
                        format!("{} item(s) couldn't be put back", r.skipped.len())
                    },
                    errors: r.skipped,
                    undo: None,
                    unhide: None,
                },
                Err(e) => Toast {
                    ok: false,
                    title: "Couldn't undo that clean".into(),
                    body: e,
                    errors: Vec::new(),
                    undo: None,
                    unhide: None,
                },
            });
        }
        if let Some(done) = s.done.take() {
            let o = &done.outcome;
            for &i in &done.removed {
                // An item failed if its path or name appears in an error message.
                let r = &self.rows[i];
                let failed = o
                    .errors
                    .iter()
                    .any(|e| e.contains(&r.detail) || e.starts_with(&r.name));
                if !failed {
                    self.gone[i] = true;
                    self.selected[i] = false;
                }
            }
            self.disk = disk_space(&self.home);
            self.stats = stats::load();
            self.last_undo = undo::last_restorable();
            let mut body = Vec::new();
            if let (Some(b), Some((_, after))) = (done.before, self.disk) {
                body.push(format!(
                    "Free space {} → {}",
                    human_bytes(b),
                    human_bytes(after)
                ));
            }
            if o.trashed > 0 {
                body.push(format!(
                    "{} moved to the Trash; empty it to get the space back",
                    human_bytes(o.trashed)
                ));
            }
            body.extend(o.notes.iter().cloned());
            let freed = human_bytes(o.freed + o.trashed);
            self.toast = Some(Toast {
                ok: o.errors.is_empty(),
                title: if o.errors.is_empty() {
                    format!("Freed {freed}")
                } else {
                    format!(
                        "Freed {freed} · {} item(s) could not be removed",
                        o.errors.len()
                    )
                },
                body: body.join(" · "),
                errors: o.errors.clone(),
                undo: (o.trashed > 0)
                    .then(|| self.last_undo.as_ref().map(|c| c.at))
                    .flatten(),
                unhide: None,
            });
            self.phase = Phase::Idle;
        }
    }

    fn view_category(&self) -> Option<Option<Category>> {
        match self.view {
            View::Cleanup(c) => Some(c),
            _ => None,
        }
    }

    fn in_view(&self, i: usize, cat: Option<Category>) -> bool {
        !self.gone[i]
            && match cat {
                Some(c) => self.rows[i].category == c,
                None => CATEGORIES.contains(&self.rows[i].category),
            }
    }

    /// Indices visible in the current list, sorted.
    fn visible(&self) -> Vec<usize> {
        let Some(cat) = self.view_category() else {
            return Vec::new();
        };
        let q = self.search.trim().to_lowercase();
        let mut v: Vec<usize> = (0..self.rows.len())
            .filter(|&i| self.in_view(i, cat))
            .filter(|&i| {
                self.kind_filter
                    .as_ref()
                    .is_none_or(|k| &self.rows[i].kind == k)
            })
            .filter(|&i| q.is_empty() || self.rows[i].haystack.contains(&q))
            .filter(|&i| !self.review_only || self.rows[i].warn)
            .collect();
        let (key, desc) = self.sort;
        v.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a], &self.rows[b]);
            let ord = match key {
                SortKey::Size => ra.size.cmp(&rb.size),
                SortKey::Name => ra.name.to_lowercase().cmp(&rb.name.to_lowercase()),
                SortKey::Age => ra.age_days.unwrap_or(0).cmp(&rb.age_days.unwrap_or(0)),
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
        v
    }

    fn folder_tree_active(&self) -> bool {
        self.folder_mode && !self.review_only && self.view == View::Cleanup(Some(Category::Project))
    }

    fn is_open(&self, key: &Path, depth: usize) -> bool {
        self.folder_open
            .get(key)
            .copied()
            .unwrap_or(self.folder_default.unwrap_or(depth == 0))
    }

    fn folder_lines(&self, visible: &[usize]) -> Vec<Line> {
        let project_dir = |i: usize| -> Option<PathBuf> {
            self.rows[i]
                .reveal
                .as_ref()?
                .parent()
                .map(Path::to_path_buf)
        };
        let with_dirs: Vec<(usize, PathBuf)> = visible
            .iter()
            .filter_map(|&i| project_dir(i).map(|d| (i, d)))
            .collect();
        let Some(mut root) = common_ancestor(with_dirs.iter().map(|(_, d)| d.as_path())) else {
            return visible
                .iter()
                .map(|&i| Line::Item {
                    i,
                    depth: 0,
                    leaf: false,
                })
                .collect();
        };
        // Keep at least one folder level above the projects.
        if with_dirs.iter().any(|(_, d)| *d == root) {
            root.pop();
        }
        let mut tree = Node::default();
        for (i, dir) in &with_dirs {
            let mut node = &mut tree;
            if let Ok(rel) = dir.strip_prefix(&root) {
                for part in rel.components() {
                    node = node
                        .children
                        .entry(part.as_os_str().to_string_lossy().into_owned())
                        .or_default();
                }
            }
            node.items.push(*i);
        }
        let mut out = Vec::new();
        self.flatten(&tree, &root, 0, false, &mut out);
        // Items without a path (shouldn't happen for projects) go last.
        for &i in visible {
            if project_dir(i).is_none() {
                out.push(Line::Item {
                    i,
                    depth: 0,
                    leaf: false,
                });
            }
        }
        out
    }

    fn flatten(&self, node: &Node, path: &Path, depth: usize, leaf: bool, out: &mut Vec<Line>) {
        enum Entry<'a> {
            Item(usize),
            Folder(String, PathBuf, &'a Node, Vec<usize>),
        }
        let size_of = |ids: &[usize]| ids.iter().map(|&i| self.rows[i].size).sum::<u64>();
        let mut entries: Vec<Entry> = node.items.iter().map(|&i| Entry::Item(i)).collect();
        for (name, child) in &node.children {
            // Merge chains of folders that only lead to one other folder.
            let (mut label, mut key, mut cur) = (name.clone(), path.join(name), child);
            while cur.items.is_empty() && cur.children.len() == 1 {
                let (n, c) = cur.children.iter().next().unwrap();
                label = format!("{label}/{n}");
                key = key.join(n);
                cur = c;
            }
            let mut members = Vec::new();
            cur.collect(&mut members);
            entries.push(Entry::Folder(label, key, cur, members));
        }
        let (key, desc) = self.sort;
        let rank = |e: &Entry| -> (u64, String, u64) {
            match e {
                Entry::Item(i) => (
                    self.rows[*i].size,
                    self.rows[*i].name.to_lowercase(),
                    self.rows[*i].age_days.unwrap_or(0),
                ),
                Entry::Folder(label, _, _, m) => (
                    size_of(m),
                    label.to_lowercase(),
                    m.iter()
                        .filter_map(|&i| self.rows[i].age_days)
                        .min()
                        .unwrap_or(0),
                ),
            }
        };
        entries.sort_by(|a, b| {
            let (ra, rb) = (rank(a), rank(b));
            let ord = match key {
                SortKey::Size => ra.0.cmp(&rb.0),
                SortKey::Name => ra.1.cmp(&rb.1),
                SortKey::Age => ra.2.cmp(&rb.2),
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
        for e in entries {
            match e {
                Entry::Item(i) => out.push(Line::Item { i, depth, leaf }),
                // A folder holding a single item: just show the item.
                Entry::Folder(_, _, cur, members)
                    if members.len() == 1 && cur.children.is_empty() =>
                {
                    out.push(Line::Item {
                        i: members[0],
                        depth,
                        leaf: false,
                    })
                }
                Entry::Folder(label, key, cur, members) => {
                    let open = self.is_open(&key, depth);
                    out.push(Line::Folder {
                        key: key.clone(),
                        label,
                        depth,
                        members,
                    });
                    if open {
                        self.flatten(cur, &key, depth + 1, true, out);
                    }
                }
            }
        }
    }

    fn lines(&self, visible: &[usize]) -> Vec<Line> {
        if self.folder_tree_active() {
            return self.folder_lines(visible);
        }
        let grouped = !self.review_only
            && self.view == View::Cleanup(None)
            && self.search.trim().is_empty()
            && self.kind_filter.is_none();
        if !grouped {
            return visible
                .iter()
                .map(|&i| Line::Item {
                    i,
                    depth: 0,
                    leaf: false,
                })
                .collect();
        }
        let mut out = Vec::new();
        for c in CATEGORIES {
            let members: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|&i| self.rows[i].category == c)
                .collect();
            if members.is_empty() {
                continue;
            }
            out.push(Line::Group(c));
            if !self.collapsed.contains(&c) {
                out.extend(members.into_iter().map(|i| Line::Item {
                    i,
                    depth: 0,
                    leaf: false,
                }));
            }
        }
        out
    }

    fn selected_all(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| !self.gone[i] && self.selected[i])
            .collect()
    }

    fn totals(&self, cat: Option<Category>) -> (usize, u64) {
        (0..self.rows.len())
            .filter(|&i| self.in_view(i, cat))
            .fold((0, 0), |(n, b), i| (n + 1, b + self.rows[i].size))
    }

    fn check_state(&self, idx: impl Iterator<Item = usize>) -> Check {
        let (mut on, mut n) = (0, 0);
        for i in idx {
            n += 1;
            if self.selected[i] {
                on += 1;
            }
        }
        match (on, n) {
            (0, _) => Check::Off,
            (a, b) if a == b => Check::On,
            _ => Check::Mixed,
        }
    }

    fn set_all(&mut self, idx: &[usize], on: bool) {
        for &i in idx {
            self.selected[i] = on && !self.rows[i].locked;
        }
    }

    fn snapshot_tick(&mut self, ctx: &egui::Context) {
        let welcome = std::env::var("DISKDIET_SNAPSHOT_VIEW").as_deref() == Ok("welcome");
        if welcome && self.snapshot.is_some() {
            self.first_run = true;
        } else if !self.scanned || self.phase == Phase::Scanning {
            return;
        }
        let Some((path, frames)) = self.snapshot.as_mut() else {
            return;
        };
        *frames += 1;
        let (path, frames) = (path.clone(), *frames);
        ctx.request_repaint();
        if frames == 1 {
            match std::env::var("DISKDIET_SNAPSHOT_VIEW").as_deref() {
                Ok("settings" | "settings-scroll") => self.view = View::Settings,
                Ok("settings-bottom" | "automatic") => {
                    self.view = View::Settings;
                    self.settings_tab = SettingsTab::Automatic;
                }
                Ok("settings-scan") => {
                    self.view = View::Settings;
                    self.settings_tab = SettingsTab::Scan;
                }
                Ok("rules") => {
                    self.view = View::Settings;
                    self.settings_tab = SettingsTab::Rules;
                }
                Ok("dupes") => self.view = View::Cleanup(Some(Category::Dupes)),
                Ok("apps") => self.view = View::Cleanup(Some(Category::Apps)),
                Ok("personal") => self.view = View::Cleanup(Some(Category::Personal)),
                Ok("vms") => self.view = View::Cleanup(Some(Category::Vms)),
                Ok("files") => self.view = View::Cleanup(Some(Category::Files)),
                Ok("caches") => self.view = View::Cleanup(Some(Category::Cache)),
                Ok("report") => self.view = View::Report,
                Ok("stats") => self.view = View::Stats,
                Ok("projects") => self.view = View::Cleanup(Some(Category::Project)),
                Ok("ai") => self.view = View::Cleanup(Some(Category::Ai)),
                Ok("explore") => {
                    self.view = View::Explore;
                    if let Ok(dir) = std::env::var("DISKDIET_SNAPSHOT_OPEN") {
                        self.explore_dir = PathBuf::from(dir);
                    }
                }
                Ok("review") => self.review_only = true,
                Ok("folders") => {
                    self.view = View::Cleanup(Some(Category::Project));
                    self.folder_open.insert(
                        PathBuf::from(std::env::var("DISKDIET_SNAPSHOT_OPEN").unwrap_or_default()),
                        true,
                    );
                }
                Ok("progress") => {
                    self.phase = Phase::Deleting;
                    self.shared.lock().unwrap().progress = (5, 23);
                }
                _ => {}
            }
            if let Ok(tag) = std::env::var("DISKDIET_SNAPSHOT_UPDATE") {
                self.update = Some(tag);
            }
            if std::env::var("DISKDIET_SNAPSHOT_THEME").as_deref() == Ok("light") {
                ctx.set_theme(egui::Theme::Light);
            }
        }
        if frames == 6 {
            let c = ctx.clone();
            ctx.request_screenshot(move |img| {
                let _ = write_bmp(&path, &img);
                c.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let (find, rescan, all, del, esc, nums, undo_key) = ctx.input_mut(|i| {
            let nums: Vec<bool> = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ]
            .iter()
            .map(|k| i.consume_key(Modifiers::COMMAND, *k))
            .collect();
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::COMMAND, Key::R),
                !typing && i.consume_key(Modifiers::COMMAND, Key::A),
                i.consume_key(Modifiers::COMMAND, Key::Backspace),
                i.key_pressed(Key::Escape),
                nums,
                !typing && i.consume_key(Modifiers::COMMAND, Key::Z),
            )
        });
        // ⌘Z undoes the clean the banner is offering, nothing older.
        if let Some(id) = undo_key
            .then(|| self.toast.as_ref().and_then(|t| t.undo))
            .flatten()
        {
            self.start_restore(ctx, id);
        }
        if find {
            if self.view_category().is_none() {
                self.view = View::Cleanup(None);
            }
            self.focus_search = true;
        }
        if rescan {
            self.start_scan(ctx);
        }
        if all {
            let v = self.visible();
            let on = self.check_state(v.iter().copied()) != Check::On;
            self.set_all(&v, on);
        }
        if del && self.phase == Phase::Idle && !self.selected_all().is_empty() {
            self.pending = Some(self.selected_all());
        }
        if esc {
            if self.pending.is_some() {
                self.pending = None;
            } else if !self.search.is_empty() {
                self.search.clear();
            }
        }
        let views = [
            View::Cleanup(None),
            View::Cleanup(Some(Category::Project)),
            View::Cleanup(Some(Category::Cache)),
            View::Cleanup(Some(Category::Ai)),
            View::Cleanup(Some(Category::Docker)),
            View::Cleanup(Some(Category::Big)),
            View::Explore,
            View::Stats,
            View::Settings,
        ];
        for (pressed, v) in nums.iter().zip(views) {
            if *pressed {
                self.view = v;
                self.kind_filter = None;
            }
        }
    }
}

// ───────────────────────────── UI ─────────────────────────────

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        if diskdiet::notify::take_open_stats() {
            self.view = View::Stats;
        }
        self.snapshot_tick(&ctx);
        self.shortcuts(&ctx);
        let p = theme::current(&ctx);
        if self.phase != Phase::Idle {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        self.sidebar(ui, &p);
        if self.view_category().is_some() && self.scanned {
            self.action_bar(ui, &p);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(22, 18)),
            )
            .show(ui, |ui| match self.view {
                View::Cleanup(cat) => {
                    if self.scanned {
                        self.cleanup(ui, cat, &p);
                    } else {
                        self.welcome(ui, &p);
                    }
                }
                View::Explore => self.explore_view(ui, &p),
                View::Stats => self.stats_view(ui, &p),
                View::Report => self.report_view(ui, &p),
                View::Settings => self.settings_view(ui, &p),
            });
        self.confirm_dialog(&ctx, &p);
    }
}

impl App {
    fn sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(232.0)
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(12, 14)),
            )
            .show(ui, |ui| {
                // Brand
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                    icons::mark(ui.painter(), r, p.accent, p.panel);
                    ui.label(RichText::new("Disk Diet").size(16.0).strong().color(p.text));
                    let g = ui.painter().layout_no_wrap(
                        "BETA".into(),
                        FontId::proportional(9.5),
                        p.warn,
                    );
                    let (r, _) =
                        ui.allocate_exact_size(g.size() + Vec2::new(10.0, 4.0), Sense::hover());
                    ui.painter().rect_stroke(
                        r,
                        4.0,
                        Stroke::new(1.0, p.warn.gamma_multiply(0.7)),
                        StrokeKind::Inside,
                    );
                    ui.painter().galley(r.center() - g.size() / 2.0, g, p.warn);
                });
                ui.add_space(18.0);
                if let Some(tag) = self.update.clone() {
                    self.update_card(ui, &tag, p);
                    ui.add_space(14.0);
                }

                section_label(ui, "CLEAN UP", p);
                ui.add_space(2.0);
                let mut nav = vec![(View::Cleanup(None), "Everything", Icon::Grid)];
                for c in CATEGORIES {
                    nav.push((View::Cleanup(Some(c)), c.label(), category_icon(Some(c))));
                }
                for (view, label, icon) in nav {
                    let count = match view {
                        View::Cleanup(c) if self.scanned => Some(self.totals(c).0),
                        _ => None,
                    };
                    self.nav_item(ui, p, view, label, icon, count);
                }
                ui.add_space(6.0);
                section_label(ui, "FIND", p);
                ui.add_space(2.0);
                self.nav_item(ui, p, View::Explore, "Explore", Icon::Map, None);
                for c in FIND {
                    let count = (self.scanned && self.include[include_index(c)])
                        .then(|| self.totals(Some(c)).0);
                    self.nav_item(
                        ui,
                        p,
                        View::Cleanup(Some(c)),
                        c.label(),
                        category_icon(Some(c)),
                        count,
                    );
                }
                ui.add_space(6.0);
                section_label(ui, "INSIGHTS", p);
                ui.add_space(2.0);
                self.nav_item(ui, p, View::Stats, "Stats", Icon::Chart, None);
                self.nav_item(ui, p, View::Report, "Report", Icon::Report, None);
                ui.add_space(6.0);
                section_label(ui, "APP", p);
                ui.add_space(2.0);
                self.nav_item(ui, p, View::Settings, "Settings", Icon::Gear, None);

                // Pin the storage card to the bottom, laid out top-down.
                let lines = 2
                    + usize::from(self.stats.total_freed > 0)
                    + usize::from(!self.trash && !self.selected_all().is_empty());
                let card_h = 66.0 + 17.0 * lines as f32;
                let gap = ui.available_height() - card_h;
                if gap > 0.0 {
                    ui.add_space(gap);
                }
                self.storage_card(ui, p);
            });
    }

    fn nav_item(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        view: View,
        label: &str,
        icon: Icon,
        count: Option<usize>,
    ) {
        let active = self.view == view;
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 27.0), Sense::click());
        if active {
            ui.painter()
                .rect_filled(rect, 7.0, p.accent.gamma_multiply(0.14));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 7.0, p.hover);
        }
        let fg = if active { p.text } else { p.dim };
        let ic =
            Rect::from_center_size(rect.left_center() + Vec2::new(17.0, 0.0), Vec2::splat(15.0));
        icons::paint(
            ui.painter(),
            ic,
            icon,
            if active { p.accent } else { p.faint },
        );
        ui.painter().text(
            rect.left_center() + Vec2::new(34.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            fg,
        );
        if let Some(n) = count {
            let g = ui
                .painter()
                .layout_no_wrap(n.to_string(), FontId::proportional(11.0), p.dim);
            let r = Rect::from_center_size(
                rect.right_center() - Vec2::new(13.0 + g.size().x / 2.0, 0.0),
                g.size() + Vec2::new(10.0, 3.0),
            );
            ui.painter()
                .rect_filled(r, r.height() / 2.0, p.border.gamma_multiply(0.7));
            ui.painter().galley(r.center() - g.size() / 2.0, g, p.dim);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.view = view;
            self.kind_filter = None;
            self.review_only = false;
        }
    }

    fn storage_card(&self, ui: &mut Ui, p: &Palette) {
        let Some((total, free)) = self.disk else {
            return;
        };
        let selected: u64 = if self.trash {
            0
        } else {
            self.selected_all().iter().map(|&i| self.rows[i].size).sum()
        };
        let ratio_free = free as f32 / total.max(1) as f32;
        let (status, color) = if ratio_free < 0.05 {
            ("Almost full", p.danger)
        } else if ratio_free < 0.15 {
            ("Running low", p.warn)
        } else {
            ("Healthy", p.ok)
        };
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Storage").strong().color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(status).size(11.0).color(color));
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, color);
                });
            });
            ui.add_space(2.0);
            // Meter: used | selected-for-cleanup | free
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 4.0, p.border);
            let used = total.saturating_sub(free);
            let w = |b: u64| rect.width() * (b as f32 / total.max(1) as f32);
            let used_r = Rect::from_min_size(rect.min, Vec2::new(w(used), rect.height()));
            painter.rect_filled(used_r, 4.0, p.dim.gamma_multiply(0.8));
            if selected > 0 {
                let sel_w = w(selected.min(used)).max(3.0);
                let sel_r = Rect::from_min_max(
                    Pos2::new(used_r.right() - sel_w, rect.top()),
                    Pos2::new(used_r.right(), rect.bottom()),
                );
                painter.rect_filled(sel_r, 2.0, p.accent);
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(format!(
                    "{} free of {}",
                    human_bytes(free),
                    human_bytes(total)
                ))
                .size(11.5)
                .color(p.dim),
            );
            if selected > 0 {
                ui.label(
                    RichText::new(format!(
                        "{} free after cleanup",
                        human_bytes(free + selected)
                    ))
                    .size(11.5)
                    .color(p.accent),
                );
            }
            if self.stats.total_freed > 0 {
                ui.label(
                    RichText::new(format!(
                        "{} freed with Disk Diet so far",
                        human_bytes(self.stats.total_freed)
                    ))
                    .size(11.0)
                    .color(p.faint),
                );
            }
        });
    }

    fn update_card(&mut self, ui: &mut Ui, tag: &str, p: &Palette) {
        let resp = egui::Frame::new()
            .fill(p.accent.gamma_multiply(0.10))
            .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.45)))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Update available")
                        .size(12.5)
                        .strong()
                        .color(p.text),
                );
                ui.label(
                    RichText::new(format!("{tag} · see what's new"))
                        .size(11.5)
                        .color(p.accent),
                );
            })
            .response
            .interact(Sense::click())
            .on_hover_text(if cfg!(target_os = "macos") {
                "Opens the release notes.\nUpdate with: brew upgrade --cask anggerari/diskdiet/diskdiet"
            } else {
                "Opens the release notes.\nUpdate with: brew upgrade anggerari/diskdiet/diskdiet, or rerun the install script"
            });
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            open_url(&format!("{}/tag/{tag}", diskdiet::update::RELEASES));
        }
    }

    /// First launch: what the colors mean, where to look, and Trash mode.
    fn onboarding(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let home = self.home.clone();
        let width = 560.0_f32.min(ui.available_width() - 32.0);
        let mut start = false;
        let mut skip = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                icons::mark(ui.painter(), r, p.accent, p.bg);
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Welcome to Disk Diet")
                        .size(24.0)
                        .strong()
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                    ui.label(
                        RichText::new(
                            "It finds space you can safely take back: build folders, package caches, Docker leftovers and big forgotten files. Nothing is deleted until you click Clean up.",
                        )
                        .color(p.dim),
                    );
                });
                ui.add_space(18.0);

                ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                    card(ui, p, |ui| {
                        ui.set_width(ui.available_width());
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            let tip = |ui: &mut Ui, icon: Icon, color: Color32, title: &str, body: &str| {
                                ui.horizontal_top(|ui| {
                                    ui.add_space(2.0);
                                    icons::icon(ui, icon, 16.0, color);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(title).strong().color(p.text));
                                        ui.label(RichText::new(body).size(12.0).color(p.dim));
                                    });
                                });
                                ui.add_space(8.0);
                            };
                            tip(
                                ui,
                                Icon::Check,
                                p.accent,
                                "Selected means safe",
                                "Build output and caches your tools download or rebuild on their own.",
                            );
                            tip(
                                ui,
                                Icon::Warning,
                                p.warn,
                                "Needs a look",
                                "Projects with uncommitted git changes, or Docker data that might matter. Never selected for you.",
                            );
                            tip(
                                ui,
                                Icon::Trash,
                                p.dim,
                                "Changed your mind?",
                                "With Trash mode on, every cleanup can be undone with one click.",
                            );
                        });
                    });
                });
                ui.add_space(12.0);

                ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                    card(ui, p, |ui| {
                        ui.set_width(ui.available_width());
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.label(RichText::new("Where are your projects?").strong().color(p.text));
                            ui.label(
                                RichText::new("Disk Diet looks for project junk here. Caches and Docker are found on their own.")
                                    .size(12.0)
                                    .color(p.faint),
                            );
                            ui.add_space(6.0);
                            let mut remove = None;
                            let many = self.paths.len() > 1;
                            for (i, f) in self.paths.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    icons::icon(ui, Icon::Folder, 15.0, p.dim);
                                    ui.label(RichText::new(f).monospace().color(p.text));
                                    if f == "~" {
                                        ui.label(
                                            RichText::new("your home folder")
                                                .size(12.0)
                                                .color(p.faint),
                                        );
                                    }
                                    if many {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if icons::icon_button(ui, Icon::Close, p.faint, p.danger, "Remove")
                                                .clicked()
                                            {
                                                remove = Some(i);
                                            }
                                        });
                                    }
                                });
                            }
                            if let Some(i) = remove {
                                self.paths.remove(i);
                            }
                            ui.add_space(4.0);
                            if ui.button("Add folder…").clicked() {
                                if let Some(f) = pick_folder() {
                                    let f = pretty_path(Path::new(&f), &home);
                                    if !self.paths.contains(&f) {
                                        // Swap the home-folder default for something specific.
                                        if self.paths == ["~"] {
                                            self.paths.clear();
                                        }
                                        self.paths.push(f);
                                    }
                                }
                            }
                            ui.add_space(10.0);
                            let mut trash = self.trash;
                            setting_row(
                                ui,
                                p,
                                "Move to Trash instead of deleting",
                                "Lets you undo. Space comes back once you empty the Trash.",
                                |ui| {
                                    toggle(ui, &mut trash, p);
                                },
                            );
                            self.trash = trash;
                        });
                    });
                });
                ui.add_space(14.0);
                if primary_button(ui, "   Start scanning   ", p.accent, p.on_accent, !self.paths.is_empty())
                    .clicked()
                {
                    start = true;
                }
                ui.add_space(6.0);
                if ui
                    .link(RichText::new("Skip for now").size(12.0).color(p.faint))
                    .clicked()
                {
                    skip = true;
                }
                ui.add_space(24.0);
            });
        });
        if start {
            let vals = [
                (
                    "paths",
                    toml::Value::Array(
                        self.paths
                            .iter()
                            .map(|s| toml::Value::String(s.clone()))
                            .collect(),
                    ),
                ),
                ("trash", toml::Value::Boolean(self.trash)),
            ];
            if config::save_defaults(&home, &vals).is_ok() {
                self.cfg = Config::load(&home).unwrap_or_default();
            }
        }
        if start || skip {
            mark_welcomed();
            self.first_run = false;
        }
        if start {
            self.start_scan(&ctx);
        }
    }

    fn welcome(&mut self, ui: &mut Ui, p: &Palette) {
        if self.first_run && self.phase != Phase::Scanning {
            self.onboarding(ui, p);
            return;
        }
        let ctx = ui.ctx().clone();
        ui.add_space((ui.available_height() * 0.22).max(20.0));
        ui.vertical_centered(|ui| {
            if self.phase == Phase::Scanning {
                ui.add(egui::Spinner::new().size(28.0).color(p.accent));
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Scanning your storage…")
                        .heading()
                        .color(p.text),
                );
                ui.add_space(4.0);
                let msg = self.shared.lock().unwrap().message.clone();
                ui.label(RichText::new(msg).color(p.dim));
                ui.label(
                    RichText::new(format!(
                        "{}s · big folders like your home can take a minute",
                        self.scan_started.elapsed().as_secs()
                    ))
                    .size(11.5)
                    .color(p.faint),
                );
                return;
            }
            let (r, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
            icons::mark(ui.painter(), r, p.accent, p.bg);
            ui.add_space(14.0);
            ui.label(
                RichText::new("Find what's eating your storage")
                    .size(24.0)
                    .strong()
                    .color(p.text),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "node_modules, build folders, package caches, Docker leftovers and big forgotten files.\nNothing is deleted until you choose.",
                )
                .color(p.dim),
            );
            ui.add_space(16.0);
            ui.label(
                RichText::new(format!("Folders: {}", self.paths.join(", ")))
                    .size(12.5)
                    .color(p.faint),
            );
            if ui.link(RichText::new("Change folders").size(12.5)).clicked() {
                self.view = View::Settings;
            }
            ui.add_space(14.0);
            if primary_button(ui, "     Scan     ", p.accent, p.on_accent, true)
                .on_hover_text("⌘R")
                .clicked()
            {
                self.start_scan(&ctx);
            }
            ui.add_space(6.0);
            ui.label(RichText::new("⌘R").size(11.0).color(p.faint));
        });
    }

    fn top_bar(&mut self, ui: &mut Ui, cat: Option<Category>, p: &Palette) {
        let ctx = ui.ctx().clone();
        let (n, bytes) = self.totals(cat);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let title = cat.map(|c| c.label()).unwrap_or("Everything");
                ui.label(RichText::new(title).size(21.0).strong().color(p.text));
                ui.horizontal(|ui| {
                    if self.phase == Phase::Scanning {
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                        let msg = self.shared.lock().unwrap().message.clone();
                        ui.label(RichText::new(msg).size(12.0).color(p.dim));
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{n} items · {} reclaimable",
                                human_bytes(bytes)
                            ))
                            .size(12.0)
                            .color(p.dim),
                        );
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = self.phase == Phase::Idle;
                let rescan = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(RichText::new("Rescan").color(p.text))
                            .min_size(Vec2::new(0.0, 30.0)),
                    )
                    .on_hover_text("⌘R");
                if rescan.clicked() {
                    self.start_scan(&ctx);
                }
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(RichText::new("Export…").color(p.text))
                            .min_size(Vec2::new(0.0, 30.0)),
                    )
                    .on_hover_text("Save this scan as an HTML or Markdown report")
                    .clicked()
                {
                    self.view = View::Report;
                }
                // Search field with icon and shortcut hint.
                egui::Frame::new()
                    .fill(p.input)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(250.0, 22.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                icons::icon(ui, Icon::Search, 14.0, p.faint);
                                let te = egui::TextEdit::singleline(&mut self.search)
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::ZERO)
                                    .align(Align2::LEFT_CENTER)
                                    .min_size(Vec2::new(0.0, 22.0))
                                    .hint_text("Search name or path")
                                    .desired_width(196.0);
                                let resp = ui.add(te);
                                if self.focus_search {
                                    resp.request_focus();
                                    self.focus_search = false;
                                }
                                ui.label(RichText::new("⌘F").size(11.0).color(p.faint));
                            },
                        );
                    });
            });
        });
    }

    fn kind_pills(&mut self, ui: &mut Ui, cat: Option<Category>, p: &Palette) {
        let mut kinds: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        for i in 0..self.rows.len() {
            if self.in_view(i, cat) {
                let e = kinds.entry(self.rows[i].kind.clone()).or_default();
                e.0 += 1;
                e.1 += self.rows[i].size;
            }
        }
        let mut kinds: Vec<(String, (usize, u64))> = kinds.into_iter().collect();
        kinds.sort_by_key(|(_, (_, b))| std::cmp::Reverse(*b));
        kinds.truncate(7);
        let total = self.totals(cat).0;
        let mut clicked: Option<Option<String>> = None;
        let visible = self.visible();
        let mut select: Option<bool> = None;
        let projects_view =
            self.view == View::Cleanup(Some(Category::Project)) && !self.review_only;
        let folder_mode = self.folder_mode;
        let mut set_mode: Option<bool> = None;
        let mut set_default: Option<bool> = None;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let pill_btn = |ui: &mut Ui, label: &str, n: usize, active: bool| -> bool {
                let g = ui.painter().layout_no_wrap(
                    format!("{label}  {n}"),
                    FontId::proportional(12.0),
                    if active { p.text } else { p.dim },
                );
                let (r, resp) =
                    ui.allocate_exact_size(g.size() + Vec2::new(20.0, 10.0), Sense::click());
                let (fill, stroke) = if active {
                    (p.accent.gamma_multiply(0.14), p.accent.gamma_multiply(0.7))
                } else if resp.hovered() {
                    (p.hover, p.border)
                } else {
                    (Color32::TRANSPARENT, p.border)
                };
                ui.painter().rect_filled(r, r.height() / 2.0, fill);
                ui.painter().rect_stroke(
                    r,
                    r.height() / 2.0,
                    Stroke::new(1.0, stroke),
                    StrokeKind::Inside,
                );
                ui.painter().galley(r.center() - g.size() / 2.0, g, p.text);
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                resp.clicked()
            };
            let mut clear_review = false;
            if self.review_only {
                let n = visible.len();
                let g = ui.painter().layout_no_wrap(
                    format!("Needs a look  {n}"),
                    FontId::proportional(12.0),
                    p.warn,
                );
                let (r, resp) =
                    ui.allocate_exact_size(g.size() + Vec2::new(40.0, 10.0), Sense::click());
                ui.painter()
                    .rect_filled(r, r.height() / 2.0, p.warn.gamma_multiply(0.14));
                ui.painter().rect_stroke(
                    r,
                    r.height() / 2.0,
                    Stroke::new(1.0, p.warn.gamma_multiply(0.7)),
                    StrokeKind::Inside,
                );
                let text_pos = r.left_center() + Vec2::new(10.0, -g.size().y / 2.0);
                ui.painter().galley(text_pos, g, p.warn);
                let x = Rect::from_center_size(
                    r.right_center() - Vec2::new(14.0, 0.0),
                    Vec2::splat(12.0),
                );
                icons::paint(ui.painter(), x, Icon::Close, p.warn);
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.on_hover_text("Show everything again").clicked() {
                    clear_review = true;
                }
            }
            if pill_btn(
                ui,
                "All",
                total,
                self.kind_filter.is_none() && !self.review_only,
            ) {
                clicked = Some(None);
                clear_review = true;
            }
            if clear_review {
                self.review_only = false;
            }
            for (k, (n, _)) in &kinds {
                if pill_btn(ui, k, *n, self.kind_filter.as_deref() == Some(k.as_str())) {
                    clicked = Some(Some(k.clone()));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.link(RichText::new("Select none").size(12.0)).clicked() {
                    select = Some(false);
                }
                ui.label(RichText::new("·").color(p.faint));
                if ui
                    .link(RichText::new("Select all").size(12.0))
                    .on_hover_text("⌘A")
                    .clicked()
                {
                    select = Some(true);
                }
                if projects_view {
                    ui.add_space(10.0);
                    if folder_mode {
                        if ui.link(RichText::new("Collapse all").size(12.0)).clicked() {
                            set_default = Some(false);
                        }
                        ui.label(RichText::new("·").color(p.faint));
                        if ui.link(RichText::new("Expand all").size(12.0)).clicked() {
                            set_default = Some(true);
                        }
                        ui.add_space(10.0);
                    }
                    // Segmented List | Folders switch (laid out right-to-left).
                    for (label, mode) in [("Folders", true), ("List", false)] {
                        let active = folder_mode == mode;
                        let g = ui.painter().layout_no_wrap(
                            label.to_string(),
                            FontId::proportional(12.0),
                            if active { p.text } else { p.dim },
                        );
                        let (r, resp) =
                            ui.allocate_exact_size(g.size() + Vec2::new(18.0, 8.0), Sense::click());
                        let fill = if active {
                            p.card
                        } else if resp.hovered() {
                            p.hover
                        } else {
                            Color32::TRANSPARENT
                        };
                        ui.painter().rect_filled(r, 6.0, fill);
                        if active {
                            ui.painter().rect_stroke(
                                r,
                                6.0,
                                Stroke::new(1.0, p.border),
                                StrokeKind::Inside,
                            );
                        }
                        ui.painter().galley(r.center() - g.size() / 2.0, g, p.text);
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            set_mode = Some(mode);
                        }
                    }
                }
            });
        });
        if let Some(c) = clicked {
            if c.is_some() {
                self.review_only = false;
            }
            self.kind_filter = c;
        }
        if let Some(on) = select {
            self.set_all(&visible, on);
        }
        if let Some(m) = set_mode {
            self.folder_mode = m;
        }
        if let Some(d) = set_default {
            self.folder_default = Some(d);
            self.folder_open.clear();
        }
    }

    fn toast_banner(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(t) = &self.toast else { return };
        let color = if t.ok { p.ok } else { p.warn };
        let mut close = false;
        let mut undo_id = None;
        let mut unhide = None;
        egui::Frame::new()
            .fill(color.gamma_multiply(0.10))
            .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::icon(
                        ui,
                        if t.ok { Icon::Check } else { Icon::Warning },
                        18.0,
                        color,
                    );
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&t.title).strong().color(p.text));
                        if !t.body.is_empty() {
                            ui.label(RichText::new(&t.body).size(12.0).color(p.dim));
                        }
                        if !t.errors.is_empty() {
                            egui::CollapsingHeader::new(RichText::new("Show errors").size(12.0))
                                .id_salt("toast-errors")
                                .show(ui, |ui| {
                                    for e in &t.errors {
                                        ui.label(RichText::new(e).size(11.5).color(p.dim));
                                    }
                                });
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if icons::icon_button(ui, Icon::Close, p.faint, p.text, "Dismiss").clicked()
                        {
                            close = true;
                        }
                        if let Some((k, v)) = &t.unhide {
                            if ui
                                .button(RichText::new("Undo").color(p.text))
                                .on_hover_text("Show it again")
                                .clicked()
                            {
                                unhide = Some((k.clone(), v.clone()));
                            }
                        }
                        if let Some(id) = t.undo {
                            if ui
                                .button(RichText::new("Undo").color(p.text))
                                .on_hover_text("Put everything back from the Trash (⌘Z)")
                                .clicked()
                            {
                                undo_id = Some(id);
                            }
                        }
                    });
                });
            });
        if close {
            self.toast = None;
        }
        if let Some(id) = undo_id {
            self.start_restore(ui.ctx(), id);
        }
        if let Some((k, v)) = unhide {
            self.unhide(&k, &v);
            self.toast = None;
            self.start_scan(ui.ctx());
        }
        ui.add_space(10.0);
    }

    /// "Never show this again": remember it in the config and drop the row.
    fn hide(&mut self, i: usize) {
        let (key, value) = self.items[i].hide_entry(&self.home);
        match config::add_to_list(&self.home, key, &value) {
            Ok(_) => {
                self.cfg = Config::load(&self.home).unwrap_or_default();
                self.gone[i] = true;
                self.selected[i] = false;
                self.toast = Some(Toast {
                    ok: true,
                    title: format!("Hidden: {}", self.rows[i].name),
                    body: "Find it again in Settings → Hidden items.".into(),
                    errors: Vec::new(),
                    undo: None,
                    unhide: Some((key.to_string(), value)),
                });
            }
            Err(e) => {
                self.toast = Some(Toast {
                    ok: false,
                    title: "Couldn't hide that".into(),
                    body: format!("{e:#}"),
                    errors: Vec::new(),
                    undo: None,
                    unhide: None,
                });
            }
        }
    }

    /// Duplicates: keep row `i`'s file and offer its twin instead.
    fn keep_copy(&mut self, i: usize) {
        let What::Extra(e) = &self.items[i].what else {
            return;
        };
        let Some(swapped) = diskdiet::dupes::swap(e, &self.home) else {
            return;
        };
        let item = Item {
            size: swapped.size,
            what: What::Extra(swapped),
        };
        self.rows[i] = describe(&item, &self.home, self.smart);
        self.selected[i] = false;
        Arc::make_mut(&mut self.items)[i] = item;
    }

    /// "Archive instead of deleting": pack row `i`'s project into a
    /// .tar.zst, check it, then remove the folder (in the background).
    fn start_archive(&mut self, ctx: &egui::Context, i: usize) {
        let Some(project) = self.rows[i]
            .reveal
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
        else {
            return;
        };
        let rows: Vec<usize> = (0..self.rows.len())
            .filter(|&k| {
                self.rows[k]
                    .reveal
                    .as_ref()
                    .is_some_and(|r| r.starts_with(&project))
            })
            .collect();
        let (home, cfg) = (self.home.clone(), self.cfg.clone());
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        self.toast = Some(Toast {
            ok: true,
            title: format!("Archiving {}…", pretty_path(&project, &home)),
            body: String::new(),
            errors: Vec::new(),
            undo: None,
            unhide: None,
        });
        std::thread::spawn(move || {
            let res = (|| -> anyhow::Result<String> {
                let out = cfg.archive_dir.as_deref().map(|d| expand_tilde(d, &home));
                let before = diskdiet::util::dir_size(&project);
                let packed = diskdiet::archive::archive(&project, out.as_deref(), &cfg.rules)?;
                let size = std::fs::metadata(&packed.archive)
                    .map(|m| m.len())
                    .unwrap_or(0);
                let _ = stats::record(before.saturating_sub(size), 0, 1, "archive");
                undo::record_archive(&packed.archive, &project, before)?;
                Ok(format!(
                    "Archived to {} ({}), freed {}",
                    pretty_path(&packed.archive, &home),
                    human_bytes(size),
                    human_bytes(before.saturating_sub(size))
                ))
            })()
            .map_err(|e| format!("{e:#}"));
            shared.lock().unwrap().archived = Some((rows, res));
            ctx.request_repaint();
        });
    }

    /// Projects: remember a per-project rule and apply it to this row.
    fn add_rule(&mut self, i: usize, keep: Option<String>, days: Option<u32>) {
        let Some(project) = self.rows[i].reveal.as_ref().and_then(|p| p.parent()) else {
            return;
        };
        let key = pretty_path(project, &self.home);
        let older = days.map(|d| format!("{d}d"));
        let res = config::add_project_rule(&self.home, &key, keep.as_deref(), older.as_deref());
        self.cfg = Config::load(&self.home).unwrap_or_default();
        match res {
            Ok(()) => {
                let gone = keep.is_some()
                    || days.is_some_and(|d| self.rows[i].age_days.is_some_and(|a| a < d as u64));
                if gone {
                    self.gone[i] = true;
                    self.selected[i] = false;
                }
                self.toast = Some(Toast {
                    ok: true,
                    title: match (&keep, days) {
                        (Some(k), _) => format!("{k} in {key} will be kept"),
                        (_, Some(d)) => format!("{key} is cleaned only after {d} days untouched"),
                        _ => "Rule saved".into(),
                    },
                    body: "Change it in Settings → Rules.".into(),
                    errors: Vec::new(),
                    undo: None,
                    unhide: None,
                });
            }
            Err(e) => {
                self.toast = Some(Toast {
                    ok: false,
                    title: "Couldn't save that rule".into(),
                    body: format!("{e:#}"),
                    errors: Vec::new(),
                    undo: None,
                    unhide: None,
                })
            }
        }
    }

    fn unhide(&mut self, key: &str, value: &str) {
        let res = config::remove_from_list(&self.home, key, value);
        self.cfg = Config::load(&self.home).unwrap_or_default();
        if let Err(e) = res {
            self.settings_note = Some((format!("Couldn't unhide: {e:#}"), false));
        }
    }

    /// Docker Desktop's disk file holds space Docker no longer uses.
    fn docker_disk_card(&self, ui: &mut Ui, p: &Palette) {
        let Some(d) = &self.docker_disk else { return };
        egui::Frame::new()
            .fill(p.warn.gamma_multiply(0.08))
            .stroke(Stroke::new(1.0, p.warn.gamma_multiply(0.4)))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::icon(ui, Icon::Cube, 18.0, theme::DOCKER_BLUE);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Docker's disk file holds {} but only uses {}. ~{} is stuck.",
                                human_bytes(d.on_disk),
                                human_bytes(d.used),
                                human_bytes(d.stuck())
                            ))
                            .strong()
                            .color(p.text),
                        );
                        for a in d.advice() {
                            ui.label(RichText::new(format!("· {a}")).size(12.0).color(p.dim));
                        }
                    });
                });
            });
        ui.add_space(10.0);
    }

    fn cleanup(&mut self, ui: &mut Ui, cat: Option<Category>, p: &Palette) {
        if let Some(c) = cat.filter(|c| FIND.contains(c)) {
            if !self.include[include_index(c)] {
                self.find_intro(ui, c, p);
                return;
            }
        }
        self.top_bar(ui, cat, p);
        ui.add_space(12.0);
        self.toast_banner(ui, p);
        if cat.is_none() && !self.review_only {
            self.overview(ui, p);
            self.grew_card(ui, p);
        }
        if cat == Some(Category::Personal) && self.needs_access {
            self.access_card(ui, p);
        }
        for w in &self.warnings {
            ui.horizontal(|ui| {
                icons::icon(ui, Icon::Warning, 14.0, p.warn);
                ui.label(RichText::new(w).size(12.0).color(p.warn));
            });
        }
        if matches!(cat, None | Some(Category::Docker)) {
            self.docker_disk_card(ui, p);
        }
        self.kind_pills(ui, cat, p);
        ui.add_space(10.0);

        let visible = self.visible();
        if visible.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                icons::icon(ui, category_icon(cat), 28.0, p.faint);
                ui.add_space(8.0);
                let msg = if !self.search.is_empty() || self.kind_filter.is_some() {
                    "Nothing matches your filter."
                } else if cat == Some(Category::Big) && !self.include[4] {
                    "Big files aren't scanned yet. Turn them on in Settings, then rescan."
                } else if cat.is_some_and(|c| FIND.contains(&c)) {
                    "Nothing found here."
                } else {
                    "Nothing to clean here. Already lean."
                };
                ui.label(RichText::new(msg).color(p.dim));
            });
            return;
        }
        self.table(ui, &visible, p);
    }

    fn table(&mut self, ui: &mut Ui, visible: &[usize], p: &Palette) {
        let lines = self.lines(visible);
        let max = visible
            .iter()
            .map(|&i| self.rows[i].size)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let busy = self.phase != Phase::Idle;
        let master = self.check_state(visible.iter().copied());
        let mut toggle_master = false;
        let mut toggles: Vec<usize> = Vec::new();
        let mut group_set: Option<(Category, bool)> = None;
        let mut collapse: Option<Category> = None;
        let mut folder_toggle: Option<(PathBuf, bool)> = None;
        let mut folder_set: Option<(Vec<usize>, bool)> = None;
        let mut delete_one: Option<usize> = None;
        let mut hide_one: Option<usize> = None;
        let mut keep_copy: Option<usize> = None;
        let mut archive_one: Option<usize> = None;
        let mut rule: Option<(usize, Option<String>, Option<u32>)> = None;
        let mut sort_click: Option<SortKey> = None;
        let sort = self.sort;
        let rows = &self.rows;
        let selected = &self.selected;
        let collapsed = &self.collapsed;

        let group_state = |c: Category| -> (Check, usize, u64) {
            let mut on = 0;
            let mut n = 0;
            let mut bytes = 0;
            for &i in visible.iter().filter(|&&i| rows[i].category == c) {
                n += 1;
                bytes += rows[i].size;
                if selected[i] {
                    on += 1;
                }
            }
            let st = match on {
                0 => Check::Off,
                x if x == n => Check::On,
                _ => Check::Mixed,
            };
            (st, n, bytes)
        };

        egui::Frame::new()
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(4, 2))
            .show(ui, |ui| {
                let heights = lines.iter().map(|l| match l {
                    Line::Group(_) => 36.0,
                    Line::Folder { .. } => 40.0,
                    Line::Item { .. } => 50.0,
                });
                TableBuilder::new(ui)
                    .id_salt("results")
                    .sense(Sense::click())
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(34.0))
                    .column(Column::remainder().clip(true).at_least(220.0))
                    .column(Column::exact(104.0))
                    .column(Column::exact(108.0))
                    .column(Column::exact(118.0))
                    .column(Column::exact(92.0))
                    .header(30.0, |mut h| {
                        h.col(|ui| {
                            if check_widget(ui, master, p).clicked() && !busy {
                                toggle_master = true;
                            }
                        });
                        let mut head =
                            |ui: &mut Ui, label: &str, key: Option<SortKey>, right: bool| {
                                let arrow = match key {
                                    Some(k) if k == sort.0 => {
                                        if sort.1 {
                                            " ↓"
                                        } else {
                                            " ↑"
                                        }
                                    }
                                    _ => "",
                                };
                                let text = RichText::new(format!("{label}{arrow}"))
                                    .size(10.5)
                                    .strong()
                                    .color(p.faint);
                                let layout = if right {
                                    Layout::right_to_left(Align::Center)
                                } else {
                                    Layout::left_to_right(Align::Center)
                                };
                                ui.with_layout(layout, |ui| {
                                    let sense = if key.is_some() {
                                        Sense::click()
                                    } else {
                                        Sense::hover()
                                    };
                                    let r = ui.add(egui::Label::new(text).sense(sense));
                                    if let Some(k) = key {
                                        if r.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if r.clicked() {
                                            sort_click = Some(k);
                                        }
                                    }
                                });
                            };
                        h.col(|ui| head(ui, "NAME", Some(SortKey::Name), false));
                        h.col(|ui| head(ui, "TYPE", None, false));
                        h.col(|ui| head(ui, "LAST TOUCHED", Some(SortKey::Age), false));
                        h.col(|ui| head(ui, "SIZE", Some(SortKey::Size), true));
                        h.col(|ui| head(ui, "", None, false));
                    })
                    .body(|body| {
                        body.heterogeneous_rows(heights, |mut row| match &lines[row.index()] {
                            Line::Folder {
                                key,
                                label,
                                depth,
                                members,
                            } => {
                                let (mut on, mut bytes, mut newest) = (0, 0u64, None::<u64>);
                                for &i in members {
                                    bytes += rows[i].size;
                                    on += usize::from(selected[i]);
                                    if let Some(d) = rows[i].age_days {
                                        newest = Some(newest.map_or(d, |n: u64| n.min(d)));
                                    }
                                }
                                let st = match on {
                                    0 => Check::Off,
                                    x if x == members.len() => Check::On,
                                    _ => Check::Mixed,
                                };
                                let open = self.is_open(key, *depth);
                                let mut action = false;
                                row.col(|ui| {
                                    if check_widget(ui, st, p).clicked() && !busy {
                                        folder_set = Some((members.clone(), st != Check::On));
                                        action = true;
                                    }
                                });
                                row.col(|ui| {
                                    ui.add_space(*depth as f32 * 18.0);
                                    let chev = if open {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    };
                                    icons::icon(ui, chev, 14.0, p.dim);
                                    icons::icon(ui, Icon::Folder, 15.0, p.dim);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(label).strong().color(p.text),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(pretty_path(key, &self.home));
                                    ui.label(
                                        RichText::new(format!("{} items", members.len()))
                                            .size(12.0)
                                            .color(p.faint),
                                    );
                                });
                                row.col(|_| {});
                                row.col(|ui| {
                                    if let Some(d) = newest {
                                        ui.label(
                                            RichText::new(age_words(d)).size(12.5).color(p.faint),
                                        );
                                    }
                                });
                                row.col(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(human_bytes(bytes))
                                                .monospace()
                                                .strong()
                                                .color(p.text),
                                        );
                                    });
                                });
                                row.col(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if icons::icon_button(
                                            ui,
                                            Icon::Reveal,
                                            p.faint,
                                            p.text,
                                            "Show in Finder",
                                        )
                                        .clicked()
                                        {
                                            engine::reveal(key);
                                            action = true;
                                        }
                                    });
                                });
                                if !action && row.response().clicked() {
                                    folder_toggle = Some((key.clone(), open));
                                }
                            }
                            Line::Group(c) => {
                                let c = *c;
                                let (st, n, bytes) = group_state(c);
                                let is_collapsed = collapsed.contains(&c);
                                row.col(|ui| {
                                    if check_widget(ui, st, p).clicked() && !busy {
                                        group_set = Some((c, st != Check::On));
                                    }
                                });
                                row.col(|ui| {
                                    let chev = if is_collapsed {
                                        Icon::ChevronRight
                                    } else {
                                        Icon::ChevronDown
                                    };
                                    icons::icon(ui, chev, 14.0, p.dim);
                                    icons::icon(ui, category_icon(Some(c)), 15.0, p.dim);
                                    ui.label(RichText::new(c.label()).strong().color(p.text));
                                    ui.label(
                                        RichText::new(format!("{n} items"))
                                            .size(12.0)
                                            .color(p.faint),
                                    );
                                });
                                row.col(|_| {});
                                row.col(|_| {});
                                row.col(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(human_bytes(bytes))
                                                .monospace()
                                                .strong()
                                                .color(p.text),
                                        );
                                    });
                                });
                                row.col(|_| {});
                                if row.response().clicked() && group_set.is_none() {
                                    collapse = Some(c);
                                }
                            }
                            Line::Item { i, depth, leaf } => {
                                let (i, depth, leaf) = (*i, *depth, *leaf);
                                let r = &rows[i];
                                let sel = selected[i];
                                // Inside a project folder, name the thing being cleaned.
                                let leaf_name = if leaf {
                                    r.reveal
                                        .as_ref()
                                        .and_then(|p| p.file_name())
                                        .map(|n| n.to_string_lossy().into_owned())
                                } else {
                                    None
                                };
                                row.set_selected(sel);
                                let mut action = false;
                                row.col(|ui| {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                                    paint_check(
                                        ui,
                                        rect,
                                        if sel { Check::On } else { Check::Off },
                                        p,
                                    );
                                });
                                row.col(|ui| {
                                    ui.add_space(depth as f32 * 18.0);
                                    chip(ui, &r.chip);
                                    ui.add_space(2.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(
                                                        leaf_name.as_deref().unwrap_or(&r.name),
                                                    )
                                                    .color(p.text)
                                                    .strong(),
                                                )
                                                .truncate(),
                                            );
                                            for (text, tone) in &r.pills {
                                                pill(ui, text, *tone, p);
                                            }
                                        });
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&r.detail).size(11.5).color(p.faint),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&r.detail);
                                    });
                                });
                                row.col(|ui| {
                                    ui.label(RichText::new(&r.type_label).size(12.5).color(p.dim));
                                });
                                row.col(|ui| {
                                    ui.label(RichText::new(&r.age).size(12.5).color(p.dim));
                                });
                                row.col(|ui| {
                                    let rect = ui.max_rect();
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let c = if r.size >= 1 << 30 { p.text } else { p.dim };
                                        ui.label(RichText::new(&r.size_label).monospace().color(c));
                                    });
                                    let w = (r.size as f32 / max).sqrt() * (rect.width() - 10.0);
                                    let y = rect.bottom() - 8.0;
                                    ui.painter().line_segment(
                                        [
                                            Pos2::new(rect.right() - w.max(3.0), y),
                                            Pos2::new(rect.right(), y),
                                        ],
                                        Stroke::new(2.5, r.chip.color().gamma_multiply(0.55)),
                                    );
                                });
                                row.col(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if !busy
                                            && !r.locked
                                            && icons::icon_button(
                                                ui,
                                                Icon::Trash,
                                                p.faint,
                                                p.danger,
                                                "Clean up just this",
                                            )
                                            .clicked()
                                        {
                                            delete_one = Some(i);
                                            action = true;
                                        }
                                        if let Some(path) = &r.reveal {
                                            if icons::icon_button(
                                                ui,
                                                Icon::Reveal,
                                                p.faint,
                                                p.text,
                                                "Show in Finder",
                                            )
                                            .clicked()
                                            {
                                                engine::reveal(path);
                                                action = true;
                                            }
                                        }
                                        if !busy
                                            && icons::icon_button(
                                                ui,
                                                Icon::EyeOff,
                                                p.faint,
                                                p.text,
                                                "Never show this again",
                                            )
                                            .clicked()
                                        {
                                            hide_one = Some(i);
                                            action = true;
                                        }
                                    });
                                });
                                let resp = row.response();
                                if !action && !busy && !r.locked && resp.clicked() {
                                    toggles.push(i);
                                }
                                let resp = if r.locked {
                                    resp.on_hover_text(
                                        "Disk Diet only shows this. The note says what to do.",
                                    )
                                } else {
                                    resp
                                };
                                resp.context_menu(|ui| {
                                    if r.category == Category::Dupes
                                        && ui.button("Keep this copy instead").clicked()
                                    {
                                        keep_copy = Some(i);
                                        ui.close();
                                    }
                                    if r.category == Category::Project && r.kind != "Git" {
                                        if let Some(dir) = r
                                            .reveal
                                            .as_ref()
                                            .and_then(|p| p.file_name())
                                            .map(|n| n.to_string_lossy().into_owned())
                                        {
                                            if ui
                                                .button(format!(
                                                    "Always keep {dir} in this project"
                                                ))
                                                .clicked()
                                            {
                                                rule = Some((i, Some(dir), None));
                                                ui.close();
                                            }
                                        }
                                        if ui.button("Archive instead of deleting").clicked() {
                                            archive_one = Some(i);
                                            ui.close();
                                        }
                                        ui.menu_button(
                                            "Clean this project only when untouched for",
                                            |ui| {
                                                for d in [3u32, 7, 14, 30] {
                                                    if ui.button(format!("{d} days")).clicked() {
                                                        rule = Some((i, None, Some(d)));
                                                        ui.close();
                                                    }
                                                }
                                            },
                                        );
                                        ui.separator();
                                    }
                                    if ui.button("Never show this again").clicked() {
                                        hide_one = Some(i);
                                        ui.close();
                                    }
                                    if let Some(path) = &r.reveal {
                                        if ui.button("Show in Finder").clicked() {
                                            engine::reveal(path);
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        });
                    });
            });

        if toggle_master {
            self.set_all(visible, master != Check::On);
        }
        for i in toggles {
            self.selected[i] = !self.selected[i];
        }
        if let Some((c, on)) = group_set {
            let members: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|&i| self.rows[i].category == c)
                .collect();
            self.set_all(&members, on);
        }
        if let Some((key, open)) = folder_toggle {
            self.folder_open.insert(key, !open);
        }
        if let Some((members, on)) = folder_set {
            self.set_all(&members, on);
        }
        if let Some(c) = collapse {
            if !self.collapsed.remove(&c) {
                self.collapsed.insert(c);
            }
        }
        if let Some(i) = delete_one {
            self.pending = Some(vec![i]);
        }
        if let Some(i) = hide_one {
            self.hide(i);
        }
        if let Some(i) = keep_copy {
            self.keep_copy(i);
        }
        if let Some(i) = archive_one {
            self.start_archive(ui.ctx(), i);
        }
        if let Some((i, keep, days)) = rule {
            self.add_rule(i, keep, days);
        }
        if let Some(k) = sort_click {
            self.sort = if self.sort.0 == k {
                (k, !self.sort.1)
            } else {
                (k, k != SortKey::Name)
            };
        }
    }

    fn action_bar(&mut self, ui: &mut Ui, p: &Palette) {
        egui::Panel::bottom("actions")
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(22, 12)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let sel = self.selected_all();
                    let bytes: u64 = sel.iter().map(|&i| self.rows[i].size).sum();
                    if self.phase == Phase::Deleting {
                        let (d, t) = self.shared.lock().unwrap().progress;
                        let target = d as f32 / t.max(1) as f32;
                        let frac = ui.ctx().animate_value_with_time(
                            egui::Id::unique("clean-progress"),
                            target,
                            0.25,
                        );
                        ui.label(
                            RichText::new(format!("Cleaning up… {d} of {t}"))
                                .strong()
                                .color(p.text),
                        );
                        ui.add_space(4.0);
                        // Slim track with a filled part that never collapses into a blob.
                        let (r, _) = ui.allocate_exact_size(Vec2::new(240.0, 6.0), Sense::hover());
                        ui.painter().rect_filled(r, 3.0, p.border);
                        if frac > 0.0 {
                            let mut f = r;
                            f.set_width((r.width() * frac).max(6.0));
                            ui.painter().rect_filled(f, 3.0, p.accent);
                        }
                        ui.label(
                            RichText::new(format!("{:.0}%", target * 100.0))
                                .monospace()
                                .color(p.dim),
                        );
                    } else if sel.is_empty() {
                        ui.label(
                            RichText::new("Select items to clean up. Click a row to toggle it.")
                                .color(p.dim),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!("{} selected", sel.len()))
                                .strong()
                                .color(p.text),
                        );
                        ui.label(RichText::new("·").color(p.faint));
                        ui.label(RichText::new(human_bytes(bytes)).monospace().color(p.text));
                        let warn = sel.iter().filter(|&&i| self.rows[i].warn).count();
                        if warn > 0 {
                            ui.add_space(6.0);
                            let resp = ui
                                .horizontal(|ui| {
                                    icons::icon(ui, Icon::Warning, 14.0, p.warn);
                                    ui.label(
                                        RichText::new(format!("{warn} need a second look"))
                                            .size(12.0)
                                            .color(p.warn)
                                            .underline(),
                                    );
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text("Show only these items");
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                self.review_only = true;
                                self.view = View::Cleanup(None);
                                self.kind_filter = None;
                                self.search.clear();
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let idle = self.phase == Phase::Idle;
                        let label = if self.phase == Phase::Deleting {
                            "Cleaning up…".to_string()
                        } else if sel.is_empty() {
                            "Clean up".to_string()
                        } else if self.trash {
                            format!("Move {} to Trash", human_bytes(bytes))
                        } else {
                            format!("Clean up {}", human_bytes(bytes))
                        };
                        if primary_button(
                            ui,
                            &format!("  {label}  "),
                            p.danger,
                            Color32::WHITE,
                            idle && !sel.is_empty(),
                        )
                        .on_hover_text("⌘⌫")
                        .clicked()
                        {
                            self.pending = Some(sel.clone());
                        }
                        if self.trash {
                            ui.label(RichText::new("Trash mode").size(11.5).color(p.faint));
                        }
                    });
                });
            });
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(idx) = self.pending.clone() else {
            return;
        };
        let bytes: u64 = idx.iter().map(|&i| self.rows[i].size).sum();
        let mut by_cat: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
        for &i in &idx {
            let e = by_cat.entry(self.rows[i].category.label()).or_default();
            e.0 += 1;
            e.1 += self.rows[i].size;
        }
        let warn = idx.iter().filter(|&&i| self.rows[i].warn).count();
        let docker = idx
            .iter()
            .filter(|&&i| self.rows[i].category == Category::Docker)
            .count();
        let verb = if self.trash {
            "Move to Trash"
        } else {
            "Clean up"
        };
        let title = if idx.len() == 1 {
            format!("{verb} {}?", self.rows[idx[0]].name)
        } else {
            format!("{verb} {} items?", idx.len())
        };
        let trash = self.trash;

        let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, 9.0, p.danger.gamma_multiply(0.14));
                icons::paint(ui.painter(), r.shrink(9.0), Icon::Trash, p.danger);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&title).size(16.0).strong().color(p.text));
                    ui.label(
                        RichText::new(format!("About {} of storage", human_bytes(bytes)))
                            .color(p.dim),
                    );
                });
            });
            ui.add_space(10.0);
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                for (label, (n, b)) in &by_cat {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(*label).color(p.text));
                        ui.label(RichText::new(format!("{n}")).color(p.faint));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(human_bytes(*b)).monospace().color(p.dim));
                        });
                    });
                }
            });
            ui.add_space(8.0);
            let note = |ui: &mut Ui, icon: Icon, warn: bool, text: &str| {
                ui.horizontal(|ui| {
                    icons::icon(ui, icon, 14.0, if warn { p.warn } else { p.faint });
                    ui.label(RichText::new(text).size(12.5).color(if warn {
                        p.warn
                    } else {
                        p.dim
                    }));
                });
            };
            if trash {
                note(
                    ui,
                    Icon::Check,
                    false,
                    "Items go to the Trash. Space comes back after you empty it.",
                );
            } else {
                note(
                    ui,
                    Icon::Check,
                    false,
                    "Can't be undone. Build folders and caches regenerate when needed.",
                );
            }
            if docker > 0 {
                note(
                    ui,
                    Icon::Cube,
                    false,
                    &format!("{docker} Docker item(s) are always removed permanently."),
                );
            }
            if warn > 0 {
                note(
                    ui,
                    Icon::Warning,
                    true,
                    &format!("{warn} item(s) have uncommitted changes or volume data."),
                );
            }
            ui.add_space(14.0);
            let mut go = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    go = primary_button(ui, &format!("  {verb}  "), p.danger, Color32::WHITE, true)
                        .clicked();
                    cancel = ui
                        .add(egui::Button::new("Cancel").min_size(Vec2::new(0.0, 32.0)))
                        .clicked();
                });
            });
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            (go || enter, cancel)
        });
        let (go, cancel) = modal.inner;
        if go {
            self.start_delete(ctx, idx);
        } else if cancel || modal.should_close() {
            self.pending = None;
        }
    }

    fn stats_view(&mut self, ui: &mut Ui, p: &Palette) {
        egui::ScrollArea::vertical().show(ui, |ui| self.stats_inner(ui, p));
    }

    fn stats_inner(&mut self, ui: &mut Ui, p: &Palette) {
        ui.label(RichText::new("Stats").size(21.0).strong().color(p.text));
        ui.label(
            RichText::new("Everything Disk Diet has cleaned on this computer: CLI, app and background service.")
                .size(12.0)
                .color(p.dim),
        );
        ui.add_space(16.0);
        if let Some(c) = self.last_undo.clone() {
            let mut go = false;
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Changed your mind?").strong().color(p.text));
                        let n = {
                            let mut l: Vec<&str> = c.pending().map(|e| e.label.as_str()).collect();
                            l.dedup();
                            l.len()
                        };
                        ui.label(
                            RichText::new(format!(
                                "The clean from {} moved {} item(s), {} to the Trash. Put them back where they were.",
                                age_words(now_secs().saturating_sub(c.at) / 86_400),
                                n,
                                human_bytes(c.pending_size())
                            ))
                            .size(12.0)
                            .color(p.dim),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = self.phase == Phase::Idle;
                        if ui
                            .add_enabled(enabled, egui::Button::new("Put back"))
                            .clicked()
                        {
                            go = true;
                        }
                    });
                });
            });
            if go {
                self.start_restore(ui.ctx(), c.at);
                self.view = View::Cleanup(None);
            }
            ui.add_space(16.0);
        }
        self.forecast_card(ui, p);
        let s = &self.stats;
        if s.runs == 0 {
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("No cleanups yet").strong().color(p.text));
                ui.label(
                    RichText::new("Scan, clean something up, and your totals show up here.")
                        .color(p.dim),
                );
            });
            return;
        }
        ui.columns(3, |cols| {
            let tiles = [
                (
                    "Freed in total",
                    human_bytes(s.total_freed + s.total_trashed),
                    true,
                ),
                ("Items removed", s.items_removed.to_string(), false),
                ("Cleanups", s.runs.to_string(), false),
            ];
            for (ui, (label, value, accent)) in cols.iter_mut().zip(tiles) {
                card(ui, p, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(label).size(11.5).color(p.faint));
                    ui.label(RichText::new(value).size(26.0).strong().color(if accent {
                        p.accent
                    } else {
                        p.text
                    }));
                });
            }
        });
        ui.add_space(16.0);
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Recent cleanups").strong().color(p.text));
            ui.add_space(8.0);
            let n_runs = s.history.len().min(24);
            let runs = &s.history[s.history.len() - n_runs..];
            let max = runs
                .iter()
                .map(|r| r.freed + r.trashed)
                .max()
                .unwrap_or(1)
                .max(1) as f32;
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 110.0), Sense::hover());
            let slot = rect.width() / 24.0;
            for (k, r) in runs.iter().enumerate() {
                let h = ((r.freed + r.trashed) as f32 / max) * (rect.height() - 10.0);
                let x = rect.left() + slot * k as f32 + slot * 0.2;
                let bar = Rect::from_min_max(
                    Pos2::new(x, rect.bottom() - h.max(2.0)),
                    Pos2::new(x + slot * 0.6, rect.bottom()),
                );
                let resp = ui.interact(
                    bar.expand(2.0),
                    ui.scope_id().with(("bar", k)),
                    Sense::hover(),
                );
                let c = if resp.hovered() {
                    p.accent
                } else {
                    p.accent.gamma_multiply(0.65)
                };
                ui.painter().rect_filled(bar, 3.0, c);
                resp.on_hover_text(format!(
                    "{} · {} item(s) · via {}",
                    human_bytes(r.freed + r.trashed),
                    r.items,
                    r.source
                ));
            }
            ui.painter().line_segment(
                [rect.left_bottom(), rect.right_bottom()],
                Stroke::new(1.0, p.border),
            );
            ui.add_space(10.0);
            let now = now_secs();
            for r in s.history.iter().rev().take(8) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(age_words(now.saturating_sub(r.at) / 86_400)).color(p.dim),
                    );
                    ui.label(
                        RichText::new(format!("via {}", r.source))
                            .size(12.0)
                            .color(p.faint),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(human_bytes(r.freed + r.trashed))
                                .monospace()
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!("{} items", r.items))
                                .size(12.0)
                                .color(p.faint),
                        );
                    });
                });
            }
        });
    }

    /// Measure `dir`'s children in the background, filling in as each finishes.
    fn explore_load(&self, ctx: &egui::Context, dir: &Path) {
        {
            let mut s = self.shared.lock().unwrap();
            if s.explore.contains_key(dir) {
                return;
            }
            s.explore.insert(dir.to_path_buf(), (Vec::new(), false));
        }
        let (shared, ctx, dir) = (self.shared.clone(), ctx.clone(), dir.to_path_buf());
        std::thread::spawn(move || {
            use rayon::prelude::*;
            let entries = diskdiet::explore::list(&dir);
            shared
                .lock()
                .unwrap()
                .explore
                .insert(dir.clone(), (entries.clone(), false));
            ctx.request_repaint();
            entries.par_iter().enumerate().for_each(|(k, e)| {
                let size = diskdiet::explore::measure(e);
                if let Some((list, _)) = shared.lock().unwrap().explore.get_mut(&dir) {
                    if let Some(slot) = list.get_mut(k) {
                        slot.size = size;
                    }
                }
                ctx.request_repaint();
            });
            if let Some((_, done)) = shared.lock().unwrap().explore.get_mut(&dir) {
                *done = true;
            }
            ctx.request_repaint();
        });
    }

    /// "What's big" map. Read-only: there's no delete button here on purpose.
    fn explore_view(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let dir = self.explore_dir.clone();
        self.explore_load(&ctx, &dir);
        let (mut entries, done) = self
            .shared
            .lock()
            .unwrap()
            .explore
            .get(&dir)
            .cloned()
            .unwrap_or_default();
        diskdiet::explore::sort(&mut entries);
        let total: u64 = entries.iter().map(|e| e.size).sum();
        let mut go: Option<PathBuf> = None;
        let mut protect: Option<PathBuf> = None;

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Explore").size(21.0).strong().color(p.text));
                ui.label(
                    RichText::new("See what takes up space. Nothing here deletes anything.")
                        .size(12.0)
                        .color(p.dim),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Choose folder…").clicked() {
                    if let Some(f) = pick_folder() {
                        go = Some(PathBuf::from(f));
                    }
                }
                if ui.button("Home").clicked() {
                    go = Some(self.home.clone());
                }
            });
        });
        ui.add_space(10.0);
        self.toast_banner(ui, p);

        // Breadcrumb: ~ / code / app
        ui.horizontal_wrapped(|ui| {
            let (base, rest) = match dir.strip_prefix(&self.home) {
                Ok(rest) => (self.home.clone(), rest.to_path_buf()),
                Err(_) => (
                    PathBuf::from("/"),
                    dir.strip_prefix("/").unwrap_or(&dir).to_path_buf(),
                ),
            };
            let mut at = base.clone();
            let label = if base == self.home { "~" } else { "/" };
            if ui.link(RichText::new(label).color(p.accent)).clicked() {
                go = Some(at.clone());
            }
            for c in rest.components() {
                at.push(c);
                ui.label(RichText::new("›").color(p.faint));
                let name = c.as_os_str().to_string_lossy().into_owned();
                if at == dir {
                    ui.label(RichText::new(name).strong().color(p.text));
                } else if ui.link(RichText::new(name).color(p.accent)).clicked() {
                    go = Some(at.clone());
                }
            }
            ui.label(
                RichText::new(if done {
                    format!("  {}", human_bytes(total))
                } else {
                    format!("  {} so far, measuring…", human_bytes(total))
                })
                .size(12.0)
                .color(p.dim),
            );
        });
        ui.add_space(8.0);

        if entries.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                if done {
                    ui.label(RichText::new("This folder is empty.").color(p.dim));
                } else {
                    ui.spinner();
                    ui.label(RichText::new("Measuring…").color(p.dim));
                }
            });
        } else {
            let avail = ui.available_size();
            let list_w = 300.0_f32.min(avail.x * 0.4);
            ui.horizontal_top(|ui| {
                let map_w = (avail.x - list_w - 16.0).max(200.0);
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(map_w, avail.y - 8.0), Sense::hover());
                if let Some(path) = treemap(ui, rect, &entries, p) {
                    go = Some(path);
                }
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.set_width(list_w);
                    ui.label(RichText::new("Biggest here").strong().color(p.text));
                    ui.add_space(4.0);
                    for e in entries.iter().take(10) {
                        ui.horizontal(|ui| {
                            icons::icon(
                                ui,
                                if e.is_dir { Icon::Folder } else { Icon::File },
                                14.0,
                                p.faint,
                            );
                            let name = RichText::new(&e.name).color(if e.is_dir {
                                p.accent
                            } else {
                                p.text
                            });
                            let resp = if e.is_dir {
                                ui.add(egui::Label::new(name).truncate().sense(Sense::click()))
                            } else {
                                ui.add(egui::Label::new(name).truncate())
                            };
                            if resp.clicked() && e.is_dir {
                                go = Some(e.path.clone());
                            }
                            resp.context_menu(|ui| {
                                if e.is_dir && ui.button("Look inside").clicked() {
                                    go = Some(e.path.clone());
                                    ui.close();
                                }
                                if ui.button("Show in Finder").clicked() {
                                    engine::reveal(&e.path);
                                    ui.close();
                                }
                                if ui.button("Never clean anything in here").clicked() {
                                    protect = Some(e.path.clone());
                                    ui.close();
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icons::icon_button(
                                    ui,
                                    Icon::Reveal,
                                    p.faint,
                                    p.text,
                                    "Show in Finder",
                                )
                                .clicked()
                                {
                                    engine::reveal(&e.path);
                                }
                                ui.label(
                                    RichText::new(human_bytes(e.size))
                                        .monospace()
                                        .size(12.0)
                                        .color(p.dim),
                                );
                            });
                        });
                    }
                });
            });
        }
        if let Some(d) = go {
            self.explore_dir = d;
        }
        if let Some(path) = protect {
            let v = pretty_path(&path, &self.home);
            let res = config::add_to_list(&self.home, "protected", &v);
            self.cfg = Config::load(&self.home).unwrap_or_default();
            self.toast = Some(Toast {
                ok: res.is_ok(),
                title: match &res {
                    Ok(_) => format!("Disk Diet won't clean anything in {v}"),
                    Err(e) => format!("Couldn't save that: {e:#}"),
                },
                body: "Undo it in Settings → Hidden.".into(),
                errors: Vec::new(),
                undo: None,
                unhide: res.is_ok().then(|| ("protected".to_string(), v.clone())),
            });
        }
    }

    /// Settings → Automatic cleanup: the background job, set up from here.
    fn auto_card(&mut self, ui: &mut Ui, p: &Palette) {
        let home = self.home.clone();
        let installed = AutoSettings::load(&home, &self.cfg);
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Automatic cleanup").strong().color(p.text));
            ui.horizontal(|ui| {
                let c = if installed.on { p.ok } else { p.faint };
                let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.5, c);
                ui.label(
                    RichText::new(auto_status(&installed, &self.stats))
                        .size(12.0)
                        .color(p.dim),
                );
            });
            ui.add_space(8.0);
            let a = &mut self.auto;
            setting_row(
                ui,
                p,
                "Clean up automatically",
                "Removes only what's safe without asking: old project folders, caches and (if you want) Docker leftovers.",
                |ui| {
                    toggle(ui, &mut a.on, p);
                },
            );
            ui.add_enabled_ui(a.on, |ui| {
                setting_row(ui, p, "How often", "", |ui| {
                    egui::ComboBox::from_id_salt("auto-every")
                        .selected_text(match a.every_days {
                            1 => "Daily",
                            30 => "Monthly",
                            _ => "Weekly",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut a.every_days, 1, "Daily");
                            ui.selectable_value(&mut a.every_days, 7, "Weekly");
                            ui.selectable_value(&mut a.every_days, 30, "Monthly");
                        });
                });
                setting_row(
                    ui,
                    p,
                    "Only projects untouched for",
                    "Projects you worked on more recently are left alone.",
                    |ui| {
                        ui.add(
                            egui::DragValue::new(&mut a.older_days)
                                .range(1..=3650)
                                .suffix(" days"),
                        );
                    },
                );
                setting_row(
                    ui,
                    p,
                    "Include Docker",
                    "Stopped containers, dangling images and build cache.",
                    |ui| {
                        toggle(ui, &mut a.docker, p);
                    },
                );
                setting_row(
                    ui,
                    p,
                    "Move to Trash",
                    "Undoable, but space comes back only after you empty the Trash.",
                    |ui| {
                        toggle(ui, &mut a.trash, p);
                    },
                );
                setting_row(
                    ui,
                    p,
                    "Notify after cleaning",
                    "A short summary when it freed 100 MB or more.",
                    |ui| {
                        toggle(ui, &mut a.notify, p);
                    },
                );
            });
            setting_row(
                ui,
                p,
                "Warn when free space drops below",
                "Checks every hour. 0 turns it off.",
                |ui| {
                    ui.add(
                        egui::DragValue::new(&mut a.alert_gb)
                            .range(0..=4000)
                            .suffix(" GB"),
                    );
                },
            );
            setting_row(
                ui,
                p,
                "Clean before the disk fills up",
                "When the trend says the disk is full within this time, clean what's safe (same as automatic cleanup) and tell you. Uses the hourly free-space check.",
                |ui| {
                    let label = |d: u32| match d {
                        0 => "Off".to_string(),
                        d => format!("Within {d} days"),
                    };
                    egui::ComboBox::from_id_salt("before-full")
                        .selected_text(label(a.before_full_days))
                        .show_ui(ui, |ui| {
                            for d in [0u32, 3, 7, 14] {
                                ui.selectable_value(&mut a.before_full_days, d, label(d));
                            }
                        });
                },
            );
            ui.add_space(6.0);
            let changed = *a != installed;
            ui.horizontal(|ui| {
                if primary_button(ui, "  Apply  ", p.accent, p.on_accent, changed).clicked() {
                    let note = self.apply_auto();
                    self.settings_note = Some(note);
                }
                if changed && ui.button("Revert").clicked() {
                    self.auto = installed.clone();
                }
            });
        });
    }

    fn apply_auto(&mut self) -> (String, bool) {
        use diskdiet::service;
        let home = self.home.clone();
        let a = self.auto.clone();
        let res = (|| -> anyhow::Result<()> {
            if a.on {
                let paths = self
                    .paths
                    .iter()
                    .map(|p| expand_tilde(p, &home))
                    .filter_map(|p| p.canonicalize().ok())
                    .collect::<Vec<_>>();
                anyhow::ensure!(!paths.is_empty(), "add a folder to scan first");
                let plan = service::CleanPlan {
                    paths,
                    every: Duration::from_secs(a.every_days * 86_400),
                    older_than: format!("{}d", a.older_days),
                    docker: a.docker,
                    caches: true,
                    trash: a.trash,
                    notify: true,
                };
                service::install(&home, &plan.job())?;
            } else {
                service::remove(&home, "clean")?;
            }
            // Cleaning before full runs from the hourly alert job.
            let alert_gb = if a.before_full_days > 0 && a.alert_gb == 0 {
                20
            } else {
                a.alert_gb
            };
            config::set_str(
                &home,
                "clean_before_full",
                (a.before_full_days > 0)
                    .then(|| format!("{}d", a.before_full_days))
                    .as_deref(),
            )?;
            if alert_gb > 0 {
                service::install(
                    &home,
                    &service::Job {
                        name: "alert",
                        every: Duration::from_secs(3600),
                        args: vec!["alert".into(), "--below".into(), format!("{alert_gb}GB")],
                    },
                )?;
            } else {
                service::remove(&home, "alert")?;
            }
            config::set_bool(&home, "notify_after_clean", a.notify)?;
            Ok(())
        })();
        self.cfg = Config::load(&home).unwrap_or_default();
        self.auto = AutoSettings::load(&home, &self.cfg);
        match res {
            Ok(()) if a.on => ("Automatic cleanup is on".into(), true),
            Ok(()) => ("Automatic cleanup is off".into(), true),
            Err(e) => (format!("Couldn't set up automatic cleanup: {e:#}"), false),
        }
    }

    /// Settings → Hidden items: everything "Never show this again" hid.
    fn hidden_card(&mut self, ui: &mut Ui, p: &Palette) {
        let mut unhide: Option<(&'static str, String)> = None;
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Hidden items").strong().color(p.text));
            ui.label(
                RichText::new(
                    "Right-click a row (or use its eye button) to hide it from future scans.",
                )
                .size(12.0)
                .color(p.dim),
            );
            ui.add_space(6.0);
            let lists: [(&'static str, &Vec<String>, &str); 3] = [
                ("protected", &self.cfg.protected, "Folder"),
                ("skip_caches", &self.cfg.skip_caches, "Cache"),
                ("keep_docker", &self.cfg.keep_docker, "Docker"),
            ];
            let mut any = false;
            for (key, values, what) in lists {
                for v in values {
                    any = true;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(what).size(11.5).color(p.faint));
                        ui.add(egui::Label::new(RichText::new(v).color(p.text)).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Unhide").clicked() {
                                unhide = Some((key, v.clone()));
                            }
                        });
                    });
                }
            }
            if !any {
                ui.label(RichText::new("Nothing hidden.").size(12.0).color(p.faint));
            }
        });
        if let Some((k, v)) = unhide {
            self.unhide(k, &v);
            self.settings_note = Some((format!("{v} will show up in the next scan"), true));
        }
    }

    fn settings_view(&mut self, ui: &mut Ui, p: &Palette) {
        let home = self.home.clone();
        let mut area = egui::ScrollArea::vertical();
        // Dev snapshots of the lower half of Settings.
        if self.snapshot.is_some()
            && std::env::var("DISKDIET_SNAPSHOT_VIEW").as_deref() == Ok("settings-scroll")
        {
            area = area.vertical_scroll_offset(600.0);
        }
        area.show(ui, |ui| {
            ui.label(RichText::new("Settings").size(21.0).strong().color(p.text));
            ui.label(
                RichText::new("Changes apply to the next scan. Save them to make them the default.")
                    .size(12.0)
                    .color(p.dim),
            );
            ui.add_space(16.0);

            // Tabs
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (tab, label) in [
                    (SettingsTab::General, "General"),
                    (SettingsTab::Scan, "What to scan"),
                    (SettingsTab::Automatic, "Automatic"),
                    (SettingsTab::Rules, "Rules"),
                    (SettingsTab::Hidden, "Hidden"),
                ] {
                    let active = self.settings_tab == tab;
                    let g = ui.painter().layout_no_wrap(
                        label.to_string(),
                        FontId::proportional(13.0),
                        if active { p.text } else { p.dim },
                    );
                    let (r, resp) =
                        ui.allocate_exact_size(g.size() + Vec2::new(22.0, 12.0), Sense::click());
                    if active {
                        ui.painter().rect_filled(r, 7.0, p.card);
                        ui.painter().rect_stroke(r, 7.0, Stroke::new(1.0, p.border), StrokeKind::Inside);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(r, 7.0, p.hover);
                    }
                    ui.painter().galley(r.center() - g.size() / 2.0, g, p.text);
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        self.settings_tab = tab;
                    }
                }
            });
            ui.add_space(14.0);
            let tab = self.settings_tab;
            if tab == SettingsTab::General {
            // Folders
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Folders to scan for projects")
                        .strong()
                        .color(p.text),
                );
                ui.add_space(6.0);
                let mut remove = None;
                for (k, path) in self.paths.iter().enumerate() {
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Folder, 15.0, p.faint);
                        ui.label(RichText::new(path).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icons::icon_button(ui, Icon::Close, p.faint, p.danger, "Remove")
                                .clicked()
                            {
                                remove = Some(k);
                            }
                        });
                    });
                }
                if let Some(k) = remove {
                    self.paths.remove(k);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Choose folder…").clicked() {
                        if let Some(f) = pick_folder() {
                            let f = pretty_path(Path::new(&f), &home);
                            if !self.paths.contains(&f) {
                                self.paths.push(f);
                            }
                        }
                    }
                    ui.label(RichText::new("or").color(p.faint));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.new_path)
                            .hint_text("~/code")
                            .desired_width(200.0),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if (ui.button("Add").clicked() || enter) && !self.new_path.trim().is_empty() {
                        let f = self.new_path.trim().to_string();
                        if !self.paths.contains(&f) {
                            self.paths.push(f);
                        }
                        self.new_path.clear();
                    }
                });
            });
            ui.add_space(12.0);

            }
            if tab == SettingsTab::Scan {
            // What to look for
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("What to look for").strong().color(p.text));
                ui.add_space(8.0);
                let descs = [
                    "node_modules, target, build, .venv and friends, next to their project files",
                    "npm, pnpm, Yarn, Cargo, Go, Xcode, Homebrew, Playwright and more",
                    "Models (Ollama, Hugging Face, LM Studio…) and AI coding tools' caches and old chat history. Never selected for you except tool caches.",
                    "Images, stopped containers, unused volumes, build cache",
                    "Installers, archives, videos and backups in Downloads, Desktop, Documents, Movies",
                    "Identical files in Downloads, Desktop, Documents, Pictures and Movies. Never selected for you.",
                    "Apps you haven't opened in 90 days, and leftovers of deleted apps. Never selected for you.",
                    "iPhone backups, Mail and Messages attachments, Time Machine snapshots. Never selected for you.",
                    "Parallels and VirtualBox machines not started in a while. Never selected for you.",
                    "Installers whose app is installed, old screenshots. Never selected for you.",
                ];
                for (k, c) in INCLUDE.iter().enumerate() {
                    let mut v = self.include[k];
                    setting_row(ui, p, c.label(), descs[k], |ui| {
                        toggle(ui, &mut v, p);
                    });
                    self.include[k] = v;
                }
                let mut days = self.older_days;
                setting_row(
                    ui,
                    p,
                    "Only projects untouched for",
                    "Skip projects you worked on recently.",
                    |ui| {
                        ui.add(
                            egui::DragValue::new(&mut days)
                                .range(0..=3650)
                                .custom_formatter(|n, _| {
                                    if n == 0.0 {
                                        "any age".into()
                                    } else {
                                        format!("{n} days")
                                    }
                                })
                                .custom_parser(|s| {
                                    s.trim()
                                        .trim_end_matches("days")
                                        .trim()
                                        .parse::<f64>()
                                        .ok()
                                        .or(Some(0.0))
                                }),
                        );
                    },
                );
                self.older_days = days;
                let perm = if cfg!(target_os = "macos") {
                    " macOS may ask for permission the first time."
                } else {
                    ""
                };
                let mut v = self.similar;
                setting_row(ui, p, "Similar photos", "With Duplicates: resized or re-saved copies of the same JPEG or PNG. The biggest one is kept.", |ui| {
                    toggle(ui, &mut v, p);
                });
                self.similar = v;
                let mut v = self.installers;
                setting_row(ui, p, "Old installers", &format!("With Old files: .dmg, .pkg, .zip and .xip in Downloads whose app is installed.{perm}"), |ui| {
                    toggle(ui, &mut v, p);
                });
                self.installers = v;
                let mut v = self.screenshots;
                setting_row(ui, p, "Old screenshots", &format!("With Old files: screenshots and screen recordings.{perm}"), |ui| {
                    toggle(ui, &mut v, p);
                });
                self.screenshots = v;
                let mut n = self.shot_days;
                setting_row(ui, p, "Screenshots older than", "", |ui| {
                    ui.add(egui::DragValue::new(&mut n).range(1..=3650).suffix(" days"));
                });
                self.shot_days = n;
                let mut n = self.vm_days;
                setting_row(ui, p, "VMs not started for", "", |ui| {
                    ui.add(egui::DragValue::new(&mut n).range(1..=3650).suffix(" days"));
                });
                self.vm_days = n;
                let mut n = self.similar_distance;
                setting_row(ui, p, "How similar photos must be", "0 = identical pixels; higher finds more, with more mistakes.", |ui| {
                    ui.add(egui::DragValue::new(&mut n).range(0..=16));
                });
                self.similar_distance = n;
                let mut dir = self.archive_dir.clone();
                setting_row(ui, p, "Archive projects to", "Where “Archive instead of deleting” writes .tar.zst files. Empty: next to the project.", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut dir).hint_text("next to the project").desired_width(200.0));
                });
                self.archive_dir = dir;
                let mut mb = self.min_mb;
                setting_row(ui, p, "Hide items smaller than", "", |ui| {
                    ui.add(egui::DragValue::new(&mut mb).range(0..=100_000).suffix(" MB"));
                });
                self.min_mb = mb;
                let mut git = self.git;
                setting_row(
                    ui,
                    p,
                    "Check git status",
                    "Flag projects with uncommitted changes and merged worktrees.",
                    |ui| {
                        toggle(ui, &mut git, p);
                    },
                );
                self.git = git;
            });
            ui.add_space(12.0);

            }
            if tab == SettingsTab::General {
            // Cleaning
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("When cleaning").strong().color(p.text));
                ui.add_space(8.0);
                let mut trash = self.trash;
                setting_row(
                    ui,
                    p,
                    "Move to Trash instead of deleting",
                    "Undoable, but space is only freed after you empty the Trash.",
                    |ui| {
                        toggle(ui, &mut trash, p);
                    },
                );
                self.trash = trash;
                let mut smart = self.smart;
                setting_row(
                    ui,
                    p,
                    "Smart cache cleanup",
                    "Use pnpm store prune, brew cleanup and uv cache prune instead of wiping.",
                    |ui| {
                        toggle(ui, &mut smart, p);
                    },
                );
                self.smart = smart;
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("App").strong().color(p.text));
                ui.add_space(8.0);
                let mut check = self.update_check;
                setting_row(
                    ui,
                    p,
                    "Check for updates",
                    "Once a day, reads the public release list on GitHub. Nothing is downloaded or sent.",
                    |ui| {
                        toggle(ui, &mut check, p);
                    },
                );
                self.update_check = check;
                if cfg!(target_os = "macos") {
                    if let Some(exe) = diskdiet::service::menubar::exe() {
                        let was = diskdiet::service::menubar::installed(&home);
                        let mut on = was;
                        setting_row(
                            ui,
                            p,
                            "Show in menu bar",
                            "Free space at a glance, and quick cleanups. Starts when you log in.",
                            |ui| {
                                toggle(ui, &mut on, p);
                            },
                        );
                        if on != was {
                            let res = if on {
                                diskdiet::service::menubar::install(&home, &exe, true)
                            } else {
                                diskdiet::service::menubar::uninstall(&home, true)
                            };
                            if let Err(e) = res {
                                self.settings_note = Some((format!("Menu bar: {e:#}"), false));
                            }
                        }
                    }
                }
            });
            ui.add_space(12.0);

            }
            if matches!(tab, SettingsTab::General | SettingsTab::Scan) {
            ui.horizontal(|ui| {
                if primary_button(ui, "  Save as defaults  ", p.accent, p.on_accent, true)
                    .clicked()
                {
                    let mut vals = vec![
                        (
                            "paths",
                            toml::Value::Array(
                                self.paths
                                    .iter()
                                    .map(|s| toml::Value::String(s.clone()))
                                    .collect(),
                            ),
                        ),
                        ("trash", toml::Value::Boolean(self.trash)),
                        ("smart_caches", toml::Value::Boolean(self.smart)),
                        ("update_check", toml::Value::Boolean(self.update_check)),
                        ("min_size", toml::Value::String(format!("{}MB", self.min_mb))),
                        ("installers", toml::Value::Boolean(self.installers)),
                        ("screenshots", toml::Value::Boolean(self.screenshots)),
                        ("screenshots_days", toml::Value::Integer(self.shot_days.into())),
                        ("vm_unused_days", toml::Value::Integer(self.vm_days.into())),
                        ("similar_distance", toml::Value::Integer(self.similar_distance.into())),
                    ];
                    if !self.archive_dir.trim().is_empty() {
                        vals.push((
                            "archive_dir",
                            toml::Value::String(self.archive_dir.trim().to_string()),
                        ));
                    }
                    if self.older_days > 0 {
                        vals.push((
                            "older_than",
                            toml::Value::String(format!("{}d", self.older_days)),
                        ));
                    }
                    self.settings_note = Some(match config::save_defaults(&home, &vals) {
                        Ok(path) => {
                            self.cfg = Config::load(&home).unwrap_or_default();
                            (format!("Saved to {}", pretty_path(&path, &home)), true)
                        }
                        Err(e) => (format!("Couldn't save: {e:#}"), false),
                    });
                }
                if ui
                    .add(egui::Button::new("Open config file").min_size(Vec2::new(0.0, 32.0)))
                    .clicked()
                {
                    let path = config::path(&home);
                    if !path.exists() {
                        let _ = Config::init(&home);
                    }
                    open_path(&path);
                }
                if let Some((msg, ok)) = &self.settings_note {
                    ui.label(
                        RichText::new(msg)
                            .size(12.0)
                            .color(if *ok { p.ok } else { p.warn }),
                    );
                }
            });
            ui.add_space(16.0);

            }
            match tab {
                SettingsTab::Automatic => {
                    self.auto_card(ui, p);
                    ui.add_space(16.0);
                }
                SettingsTab::Rules => {
                    self.rules_card(ui, p);
                    ui.add_space(16.0);
                }
                SettingsTab::Hidden => {
                    self.hidden_card(ui, p);
                    ui.add_space(16.0);
                }
                _ => {}
            }
            if matches!(tab, SettingsTab::Automatic | SettingsTab::Rules | SettingsTab::Hidden) {
                if let Some((msg, ok)) = &self.settings_note {
                    ui.label(RichText::new(msg).size(12.0).color(if *ok { p.ok } else { p.warn }));
                    ui.add_space(8.0);
                }
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Disk Diet {VERSION} (beta)"))
                        .size(12.0)
                        .color(p.faint),
                );
                ui.hyperlink_to(
                    RichText::new("GitHub").size(12.0),
                    "https://github.com/anggerari/diskdiet",
                );
                ui.hyperlink_to(
                    RichText::new("Report an issue").size(12.0),
                    "https://github.com/anggerari/diskdiet/issues",
                );
            });
        });
    }
}

/// Folders that grew since the scan about a week ago, biggest growth first.
fn grew_since_last_week() -> Vec<diskdiet::diff::Change> {
    let snaps = diskdiet::diff::load();
    diskdiet::diff::pick(&snaps, 7)
        .map(|(a, b)| diskdiet::diff::collapse(diskdiet::diff::diff(a, b)))
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.change > 0)
        .take(5)
        .collect()
}

fn category_color(c: Category, p: &Palette) -> Color32 {
    match c {
        Category::Project => p.accent,
        Category::Cache => theme::CACHE_SLATE,
        Category::Ai => theme::AI_VIOLET,
        Category::Docker => theme::DOCKER_BLUE,
        Category::Big | Category::Dupes | Category::Personal => theme::FILE_TAN,
        Category::Apps | Category::Vms => theme::DOCKER_BLUE,
        Category::Files => theme::FILE_TAN,
    }
}

/// Save dialog. Returns the chosen path.
fn pick_save_path(default_name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let out = Command::new("osascript")
        .args([
            "-e",
            &format!(
                "POSIX path of (choose file name with prompt \"Save the report\" default name \"{default_name}\")"
            ),
        ])
        .output()
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let out = Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            &format!("--filename={default_name}"),
        ])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then(|| PathBuf::from(s))
}

/// Free space over time, with the trend continued as a dashed line.
fn space_chart(
    ui: &mut Ui,
    samples: &[diskdiet::forecast::Sample],
    fc: Option<&diskdiet::forecast::Forecast>,
    below: u64,
    p: &Palette,
) {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover());
    let painter = ui.painter_at(rect.expand2(Vec2::new(4.0, 20.0)));
    let Some(first) = samples.first() else { return };
    let last = samples.last().unwrap_or(first);
    let t0 = first.at as f64;
    let now = last.at as f64;
    // Show the trend ahead for up to as long as the history goes back, max 30 days.
    let ahead = fc
        .and_then(|f| f.days_left)
        .map(|d| {
            (d * 86_400.0)
                .min((now - t0).max(86_400.0))
                .min(30.0 * 86_400.0)
        })
        .unwrap_or(0.0);
    let t1 = (now + ahead).max(t0 + 1.0);
    let top = samples
        .iter()
        .map(|s| s.free)
        .max()
        .unwrap_or(1)
        .max(below)
        .max(1) as f64
        * 1.15;
    let x = |t: f64| rect.left() + ((t - t0) / (t1 - t0)) as f32 * rect.width();
    let y = |b: f64| rect.bottom() - (b / top).clamp(0.0, 1.0) as f32 * rect.height();
    // Grid: the threshold.
    let ty = y(below as f64);
    let mut xx = rect.left();
    while xx < rect.right() {
        painter.line_segment(
            [
                Pos2::new(xx, ty),
                Pos2::new((xx + 5.0).min(rect.right()), ty),
            ],
            Stroke::new(1.0, p.warn.gamma_multiply(0.7)),
        );
        xx += 9.0;
    }
    painter.text(
        Pos2::new(rect.left() + 4.0, ty - 3.0),
        Align2::LEFT_BOTTOM,
        format!("{} alert", human_bytes(below)),
        FontId::proportional(10.5),
        p.warn,
    );
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, p.border),
    );
    let pts: Vec<Pos2> = samples
        .iter()
        .map(|s| Pos2::new(x(s.at as f64), y(s.free as f64)))
        .collect();
    // Soft fill under the line.
    if pts.len() > 1 {
        let mut area = pts.clone();
        area.push(Pos2::new(pts[pts.len() - 1].x, rect.bottom()));
        area.push(Pos2::new(pts[0].x, rect.bottom()));
        for w in pts.windows(2) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    w[0],
                    w[1],
                    Pos2::new(w[1].x, rect.bottom()),
                    Pos2::new(w[0].x, rect.bottom()),
                ],
                p.accent.gamma_multiply(0.10),
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, p.accent)));
    } else if let Some(pt) = pts.first() {
        painter.circle_filled(*pt, 3.0, p.accent);
    }
    if let (Some(f), Some(end)) = (fc, pts.last()) {
        if ahead > 0.0 {
            let target = (last.free as f64 - f.per_day * ahead / 86_400.0).max(0.0);
            let to = Pos2::new(x(now + ahead), y(target));
            let n = 24;
            for k in (0..n).step_by(2) {
                let a = end.lerp(to, k as f32 / n as f32);
                let b = end.lerp(to, (k + 1) as f32 / n as f32);
                painter.line_segment([a, b], Stroke::new(2.0, p.accent.gamma_multiply(0.6)));
            }
        }
    }
    painter.text(
        rect.left_bottom() + Vec2::new(0.0, 4.0),
        Align2::LEFT_TOP,
        diskdiet::util::date_string(first.at),
        FontId::proportional(10.5),
        p.faint,
    );
    painter.text(
        Pos2::new(x(now), rect.bottom() + 4.0),
        if ahead > 0.0 {
            Align2::CENTER_TOP
        } else {
            Align2::RIGHT_TOP
        },
        "now",
        FontId::proportional(10.5),
        p.faint,
    );
    if let Some(h) = resp.hover_pos() {
        if let Some((s, pt)) = samples
            .iter()
            .zip(&pts)
            .min_by(|a, b| (a.1.x - h.x).abs().total_cmp(&(b.1.x - h.x).abs()))
        {
            painter.circle_filled(*pt, 4.0, p.accent);
            resp.on_hover_text(format!(
                "{} free · {}",
                human_bytes(s.free),
                diskdiet::util::date_string(s.at)
            ));
        }
    }
}

impl App {
    /// The forecast sentence, if there's enough history.
    fn forecast_text(&self) -> Option<(String, bool)> {
        use diskdiet::forecast;
        let below = diskdiet::service::low_space_threshold(&self.home);
        let recent = forecast::recent(&self.space, 30, now_secs());
        let f = forecast::forecast(&recent, below)?;
        Some(match f.days_left {
            Some(d) if d < 1.0 => (format!("You're below {} now.", human_bytes(below)), true),
            Some(d) => (
                format!(
                    "Using about {} a day. At this rate you'll be below {} in {}.",
                    human_bytes(f.per_day as u64),
                    human_bytes(below),
                    forecast::describe_days(d)
                ),
                d < 21.0,
            ),
            None => ("Free space is steady or growing.".into(), false),
        })
    }

    /// Everything: what can be cleaned, split by kind, and the trend.
    fn overview(&self, ui: &mut Ui, p: &Palette) {
        let mut parts: Vec<(Category, u64)> = CATEGORIES
            .iter()
            .map(|&c| (c, self.totals(Some(c)).1))
            .filter(|(_, b)| *b > 0)
            .collect();
        parts.sort_by_key(|(_, b)| std::cmp::Reverse(*b));
        let reclaim: u64 = parts.iter().map(|(_, b)| b).sum();
        if reclaim == 0 {
            return;
        }
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} could go", human_bytes(reclaim)))
                        .strong()
                        .color(p.text),
                );
                if let Some((_, free)) = self.disk {
                    ui.label(
                        RichText::new(format!(
                            "· {} free now, {} if all of it went",
                            human_bytes(free),
                            human_bytes(free + reclaim)
                        ))
                        .size(12.0)
                        .color(p.dim),
                    );
                }
            });
            ui.add_space(4.0);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
            let painter = ui.painter();
            let mut x = rect.left();
            let gap = 2.0;
            for (k, (c, b)) in parts.iter().enumerate() {
                let w = rect.width() * (*b as f32 / reclaim as f32);
                let w = if k + 1 == parts.len() {
                    rect.right() - x
                } else {
                    w
                };
                let r = Rect::from_min_size(
                    Pos2::new(x, rect.top()),
                    Vec2::new((w - gap).max(2.0), rect.height()),
                );
                painter.rect_filled(r, 3.0, category_color(*c, p));
                x += w;
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (c, b) in &parts {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter()
                        .circle_filled(r.center(), 4.0, category_color(*c, p));
                    ui.label(
                        RichText::new(format!("{} {}", c.label(), human_bytes(*b)))
                            .size(11.5)
                            .color(p.dim),
                    );
                    ui.add_space(8.0);
                }
            });
            if let Some((text, warn)) = self.forecast_text() {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    icons::icon(ui, Icon::Chart, 13.0, if warn { p.warn } else { p.faint });
                    ui.label(RichText::new(text).size(12.0).color(if warn {
                        p.warn
                    } else {
                        p.dim
                    }));
                });
            }
        });
        ui.add_space(10.0);
    }

    /// Overview: the folders that grew most since about a week ago.
    fn grew_card(&self, ui: &mut Ui, p: &Palette) {
        if self.grew.is_empty() {
            return;
        }
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icons::icon(ui, Icon::Chart, 14.0, p.dim);
                ui.label(RichText::new("Grew since last week").strong().color(p.text));
            });
            ui.add_space(4.0);
            for c in &self.grew {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("+{}", human_bytes(c.change.unsigned_abs())))
                            .monospace()
                            .size(12.0)
                            .color(p.warn),
                    );
                    ui.label(
                        RichText::new(pretty_path(&c.path, &self.home))
                            .size(12.0)
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} → {}",
                            human_bytes(c.before),
                            human_bytes(c.after)
                        ))
                        .size(11.5)
                        .color(p.faint),
                    );
                });
            }
        });
        ui.add_space(10.0);
    }

    /// A Find section that isn't turned on yet: what it does, and a button.
    fn find_intro(&mut self, ui: &mut Ui, c: Category, p: &Palette) {
        let ctx = ui.ctx().clone();
        let (title, body, points, button): (&str, &str, &[&str], &str) = match c {
            Category::Dupes => (
                "Duplicate files",
                "Finds files that are exactly the same, compared by content, not by name.",
                &[
                    "Looks in Downloads, Desktop, Documents, Pictures and Movies",
                    "Files of 1 MB or more; the newest copy is kept",
                    "Nothing is selected for you. Right-click a copy to keep it instead",
                ],
                "Find duplicates",
            ),
            Category::Apps => (
                "Apps",
                "Apps you haven't opened in months, and files that deleted apps left in your Library.",
                &[
                    "Unused means not opened for 90 days, by Spotlight's record",
                    "Leftovers are only listed when no installed app uses them",
                    "Nothing is selected for you",
                ],
                "Look at my apps",
            ),
            Category::Vms => (
                "Virtual machines",
                "Parallels and VirtualBox machines you haven't started in a while.",
                &[
                    "Not started for 30 days (change it in Settings)",
                    "UTM and OrbStack keep theirs in a sandbox: you get a note on where to look",
                    "Nothing is selected for you. Picked VMs go to the Trash",
                ],
                "Look for VMs",
            ),
            Category::Files => (
                "Old files",
                "Installers you already used, and old screenshots and screen recordings.",
                &[
                    "Installers in Downloads whose app is already installed",
                    "Screenshots and recordings older than 30 days, grouped by month",
                    "Nothing is selected for you. Picked files go to the Trash",
                ],
                "Look for old files",
            ),
            _ => (
                "Personal",
                "Your own files that take a lot of space. Disk Diet shows them; you decide.",
                &[
                    "iPhone and iPad backups, with device name and date",
                    "Mail and Messages attachments (shown only)",
                    "Time Machine local snapshots, which macOS can thin",
                ],
                "Look at these",
            ),
        };
        ui.add_space((ui.available_height() * 0.12).max(16.0));
        ui.vertical_centered(|ui| {
            icons::icon(ui, category_icon(Some(c)), 34.0, p.accent);
            ui.add_space(10.0);
            ui.label(RichText::new(title).size(22.0).strong().color(p.text));
            ui.add_space(4.0);
            ui.label(RichText::new(body).color(p.dim));
            ui.add_space(14.0);
            ui.allocate_ui(Vec2::new(440.0_f32.min(ui.available_width()), 0.0), |ui| {
                card(ui, p, |ui| {
                    ui.set_width(ui.available_width());
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        for t in points {
                            ui.horizontal(|ui| {
                                icons::icon(ui, Icon::Check, 14.0, p.accent);
                                ui.label(RichText::new(*t).size(12.5).color(p.text));
                            });
                        }
                    });
                });
            });
            ui.add_space(14.0);
            if c == Category::Dupes {
                ui.checkbox(&mut self.similar, "Also find similar photos (JPEG, PNG)");
                ui.add_space(8.0);
            }
            let idle = self.phase == Phase::Idle;
            if primary_button(ui, &format!("   {button}   "), p.accent, p.on_accent, idle).clicked()
            {
                self.include[include_index(c)] = true;
                if c == Category::Files {
                    // Remember the choice: it stays on until turned off in Settings.
                    self.installers = true;
                    self.screenshots = true;
                    let _ = config::set_bool(&self.home, "installers", true);
                    let _ = config::set_bool(&self.home, "screenshots", true);
                    self.cfg = Config::load(&self.home).unwrap_or_default();
                }
                self.start_scan(&ctx);
            }
            if c == Category::Files && cfg!(target_os = "macos") {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("macOS may ask whether Disk Diet can read Downloads and Desktop the first time.")
                        .size(11.5)
                        .color(p.faint),
                );
            }
            if c == Category::Personal && cfg!(target_os = "macos") {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("macOS may need you to give Disk Diet Full Disk Access first.")
                        .size(11.5)
                        .color(p.faint),
                );
            }
        });
    }

    /// Personal: Mail, Messages or backups couldn't be read.
    fn access_card(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        egui::Frame::new()
            .fill(p.warn.gamma_multiply(0.08))
            .stroke(Stroke::new(1.0, p.warn.gamma_multiply(0.4)))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::icon(ui, Icon::Warning, 18.0, p.warn);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Grant Full Disk Access to see everything")
                                .strong()
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new("macOS protects Mail, Messages and device backups. Turn on Disk Diet in System Settings → Privacy & Security → Full Disk Access, then check again.")
                                .size(12.0)
                                .color(p.dim),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Check again").clicked() {
                            self.start_scan(&ctx);
                        }
                        if ui.button("Open System Settings").clicked() {
                            open_url(diskdiet::personal::ACCESS_URL);
                        }
                    });
                });
            });
        ui.add_space(10.0);
    }

    fn report_view(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new("Report").size(21.0).strong().color(p.text));
        ui.label(
            RichText::new("Save this scan as a page to share or keep. Nothing is deleted.")
                .size(12.0)
                .color(p.dim),
        );
        ui.add_space(16.0);
        if !self.scanned {
            card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Scan first").strong().color(p.text));
                ui.label(RichText::new("The report is made from your latest scan.").color(p.dim));
                ui.add_space(8.0);
                if primary_button(
                    ui,
                    "  Scan  ",
                    p.accent,
                    p.on_accent,
                    self.phase == Phase::Idle,
                )
                .clicked()
                {
                    self.start_scan(&ctx);
                }
            });
            return;
        }
        let left: Vec<usize> = (0..self.rows.len()).filter(|&i| !self.gone[i]).collect();
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("What's in it").strong().color(p.text));
            ui.add_space(6.0);
            for c in INCLUDE {
                let (n, b) = left
                    .iter()
                    .filter(|&&i| self.rows[i].category == c)
                    .fold((0, 0u64), |(n, b), &i| (n + 1, b + self.rows[i].size));
                if n == 0 {
                    continue;
                }
                ui.horizontal(|ui| {
                    icons::icon(ui, category_icon(Some(c)), 14.0, p.faint);
                    ui.label(RichText::new(c.label()).color(p.text));
                    ui.label(
                        RichText::new(format!("{n} items"))
                            .size(12.0)
                            .color(p.faint),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(human_bytes(b)).monospace().color(p.dim));
                    });
                });
            }
        });
        ui.add_space(12.0);
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            let mut html = self.report_html;
            setting_row(
                ui,
                p,
                "Format",
                "HTML opens in any browser. Markdown pastes into issues and wikis.",
                |ui| {
                    ui.selectable_value(&mut html, false, "Markdown");
                    ui.selectable_value(&mut html, true, "HTML");
                },
            );
            self.report_html = html;
            let mut anon = self.report_anon;
            setting_row(
                ui,
                p,
                "Hide folder names",
                "Your home folder is always written as ~. This also replaces folder names with folder-1, folder-2, …",
                |ui| {
                    toggle(ui, &mut anon, p);
                },
            );
            self.report_anon = anon;
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if primary_button(ui, "  Save report…  ", p.accent, p.on_accent, true).clicked() {
                let ext = if self.report_html { "html" } else { "md" };
                if let Some(path) = pick_save_path(&format!("Disk Diet report.{ext}")) {
                    let items: Vec<Item> = left.iter().map(|&i| self.items[i].clone()).collect();
                    let text = diskdiet::report::render(
                        &items,
                        &self.home,
                        &diskdiet::report::Options {
                            format: if self.report_html {
                                diskdiet::report::Format::Html
                            } else {
                                diskdiet::report::Format::Markdown
                            },
                            anonymize: self.report_anon,
                            disk: self.disk,
                            host_label: if cfg!(target_os = "macos") {
                                "Mac"
                            } else {
                                "Computer"
                            }
                            .into(),
                        },
                    );
                    self.report_note = Some(match std::fs::write(&path, text) {
                        Ok(()) => (path.display().to_string(), true),
                        Err(e) => (format!("Couldn't save: {e}"), false),
                    });
                }
            }
            if let Some((msg, ok)) = self.report_note.clone() {
                if ok {
                    ui.label(RichText::new("Saved").size(12.0).color(p.ok));
                    if ui.link(RichText::new("Open").size(12.0)).clicked() {
                        open_url(&msg);
                    }
                    if ui
                        .link(RichText::new("Show in Finder").size(12.0))
                        .clicked()
                    {
                        engine::reveal(Path::new(&msg));
                    }
                } else {
                    ui.label(RichText::new(msg).size(12.0).color(p.warn));
                }
            }
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new("Same as `diskdiet report` in the terminal.")
                .size(11.5)
                .color(p.faint),
        );
    }

    /// Stats: free space over time and where it's heading.
    fn forecast_card(&self, ui: &mut Ui, p: &Palette) {
        use diskdiet::forecast;
        let below = diskdiet::service::low_space_threshold(&self.home);
        let recent = forecast::recent(&self.space, 30, now_secs());
        let fc = forecast::forecast(&recent, below);
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Free space, last 30 days")
                    .strong()
                    .color(p.text),
            );
            match self.forecast_text() {
                Some((t, warn)) => {
                    ui.label(
                        RichText::new(t)
                            .size(12.0)
                            .color(if warn { p.warn } else { p.dim }),
                    );
                }
                None => {
                    ui.label(
                        RichText::new("A trend shows up after a few days. Disk Diet notes your free space when it opens, after scans and from the menu bar icon.")
                            .size(12.0)
                            .color(p.faint),
                    );
                }
            }
            ui.add_space(8.0);
            if !recent.is_empty() {
                space_chart(ui, &recent, fc.as_ref(), below, p);
                ui.add_space(18.0);
            }
            let grew = forecast::growth(&self.space, 7);
            if !grew.is_empty() {
                ui.label(
                    RichText::new("Grew most this week")
                        .size(12.0)
                        .strong()
                        .color(p.text),
                );
                for (c, b) in grew.iter().take(4) {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(c).size(12.0).color(p.dim));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("+{}", human_bytes(*b)))
                                    .monospace()
                                    .size(12.0)
                                    .color(p.warn),
                            );
                        });
                    });
                }
            }
        });
        ui.add_space(16.0);
    }

    /// Settings → Rules: per-project rules from right-clicking a project.
    fn rules_card(&mut self, ui: &mut Ui, p: &Palette) {
        let mut remove: Option<String> = None;
        card(ui, p, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Project rules").strong().color(p.text));
            ui.label(
                RichText::new("Right-click a project in Projects to add one: keep a folder there, or clean it only after it's been untouched for a while.")
                    .size(12.0)
                    .color(p.dim),
            );
            ui.add_space(6.0);
            if self.cfg.project.is_empty() {
                ui.label(RichText::new("No rules yet.").size(12.0).color(p.faint));
            }
            for r in &self.cfg.project {
                ui.horizontal(|ui| {
                    icons::icon(ui, Icon::Folder, 14.0, p.faint);
                    ui.label(RichText::new(&r.path).monospace().color(p.text));
                    let mut what = Vec::new();
                    if !r.keep.is_empty() {
                        what.push(format!("keep {}", r.keep.join(", ")));
                    }
                    if let Some(o) = &r.older_than {
                        what.push(format!("only after {o} untouched"));
                    }
                    ui.label(RichText::new(what.join(" · ")).size(12.0).color(p.dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(r.path.clone());
                        }
                    });
                });
            }
        });
        if let Some(path) = remove {
            let res = config::remove_project_rule(&self.home, &path);
            self.cfg = Config::load(&self.home).unwrap_or_default();
            self.settings_note = Some(match res {
                Ok(_) => (
                    format!("Removed the rule for {path}. Rescan to see its items."),
                    true,
                ),
                Err(e) => (format!("Couldn't remove it: {e:#}"), false),
            });
        }
    }
}

/// "On · weekly · last run 2 days ago, freed 2.1 GB · next in about 5 days".
fn auto_status(a: &AutoSettings, stats: &stats::Stats) -> String {
    if !a.on {
        return "Off".into();
    }
    let every = match a.every_days {
        1 => "daily",
        30 => "monthly",
        _ => "weekly",
    };
    let days = |secs: u64| match secs / 86_400 {
        0 => "today".to_string(),
        1 => "1 day".to_string(),
        d => format!("{d} days"),
    };
    let last = stats.history.iter().rev().find(|r| r.source == "auto");
    match last {
        Some(r) => {
            let since = now_secs().saturating_sub(r.at);
            let next = (a.every_days * 86_400).saturating_sub(since);
            let ago = if since < 86_400 {
                "today".to_string()
            } else {
                format!("{} ago", days(since))
            };
            let next = if next < 86_400 {
                "soon".to_string()
            } else {
                format!("in about {}", days(next))
            };
            format!(
                "On · {every} · last run {ago}, freed {} · next {next}",
                human_bytes(r.freed + r.trashed)
            )
        }
        None => format!("On · {every} · hasn't run yet"),
    }
}

/// Paint a treemap of `entries` in `rect`. Returns a folder that was clicked.
fn treemap(
    ui: &mut Ui,
    rect: Rect,
    entries: &[diskdiet::explore::Entry],
    p: &Palette,
) -> Option<PathBuf> {
    use diskdiet::explore::{squarify, Tile};
    const MAX: usize = 60;
    let shown = &entries[..entries.len().min(MAX)];
    let rest: u64 = entries.iter().skip(MAX).map(|e| e.size).sum();
    let mut sizes: Vec<u64> = shown.iter().map(|e| e.size).collect();
    if rest > 0 {
        sizes.push(rest);
    }
    let tiles = squarify(
        &sizes,
        Tile {
            x: rect.left() as f64,
            y: rect.top() as f64,
            w: rect.width() as f64,
            h: rect.height() as f64,
        },
    );
    let painter = ui.painter_at(rect);
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let mut clicked = None;
    for (k, t) in tiles.iter().enumerate() {
        let r = Rect::from_min_size(
            Pos2::new(t.x as f32, t.y as f32),
            Vec2::new(t.w as f32, t.h as f32),
        )
        .shrink(1.0);
        if r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        let entry = shown.get(k);
        let base = match entry {
            Some(e) if e.is_dir => p.accent,
            Some(_) => theme::FILE_TAN,
            None => theme::CACHE_SLATE,
        };
        let hovered = pointer.is_some_and(|pt| r.contains(pt));
        let shade = 0.55 - 0.3 * (k as f32 / tiles.len().max(1) as f32);
        let fill = base.gamma_multiply(if hovered { shade + 0.2 } else { shade });
        painter.rect_filled(r, 4.0, fill);
        let (name, size) = match entry {
            Some(e) => (e.name.clone(), e.size),
            None => (
                format!("{} smaller items", entries.len() - shown.len()),
                rest,
            ),
        };
        if r.width() > 60.0 && r.height() > 30.0 {
            let text = painter.layout(
                name.clone(),
                FontId::proportional(12.0),
                p.text,
                r.width() - 12.0,
            );
            painter.galley(r.min + Vec2::new(6.0, 5.0), text, p.text);
            if r.height() > 46.0 {
                painter.text(
                    r.min + Vec2::new(6.0, 22.0),
                    Align2::LEFT_TOP,
                    human_bytes(size),
                    FontId::monospace(11.0),
                    p.dim,
                );
            }
        }
        let id = ui.scope_id().with(("explore-tile", k));
        let resp = ui.interact(r, id, Sense::click());
        if let Some(e) = entry {
            let resp = resp.on_hover_text(format!(
                "{}\n{}{}",
                e.name,
                human_bytes(e.size),
                if e.is_dir {
                    "\nClick to look inside"
                } else {
                    "\nClick to show in Finder"
                }
            ));
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                if e.is_dir {
                    clicked = Some(e.path.clone());
                } else {
                    engine::reveal(&e.path);
                }
            }
        }
    }
    clicked
}

/// Minimal 24-bit BMP writer (no image crate needed).
fn write_bmp(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.size;
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(size as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let c = img.pixels[y * w + x];
            b.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        b.resize(b.len() + row - w * 3, 0);
    }
    std::fs::write(path, b)
}
