mod picker;
mod tui;
mod watch;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use console::style;
use indicatif::{ProgressBar, ProgressStyle};

use diskdiet::config::{self, Config};
use diskdiet::engine::{self, AutoPolicy, DeleteOptions, Item, Options};
use diskdiet::util::{free_space, human_bytes, now_secs, parse_duration, parse_size};
use diskdiet::{alert, docker, service, stats, undo};

/// Put your storage on a diet 🍔➡️🥗 (beta)
///
/// Finds and removes node_modules, build artifacts, package-manager caches,
/// Docker leftovers and big forgotten files.
#[derive(Parser)]
#[command(name = "diskdiet", version, about, long_about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show what can be cleaned (read-only)
    Scan {
        #[command(flatten)]
        filters: Filters,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Pick what to delete and delete it
    Clean {
        #[command(flatten)]
        filters: Filters,
        #[command(flatten)]
        clean: CleanFlags,
    },
    /// Find big forgotten files (installers, archives, videos, iOS backups)
    Big {
        /// Folders to search [default: Downloads, Desktop, Documents, Movies]
        paths: Vec<PathBuf>,
        /// Only files at least this big [default: 500MB]
        #[arg(long, value_parser = parse_size)]
        min_size: Option<u64>,
        #[command(flatten)]
        clean: CleanFlags,
    },
    /// Pick Docker images / containers / volumes to remove, or bulk-prune
    Docker {
        /// Skip the picker and bulk-prune like `docker system prune`
        #[arg(long)]
        prune: bool,
        #[command(flatten)]
        clean: CleanFlags,
    },
    /// Find identical files and pick extra copies to remove
    Dupes {
        /// Folders to search [default: Downloads, Desktop, Documents, Pictures, Movies]
        paths: Vec<PathBuf>,
        /// Only files at least this big [default: 1MB]
        #[arg(long, value_parser = parse_size)]
        min_size: Option<u64>,
        /// Only list the sets of copies; don't offer to delete
        #[arg(long)]
        list: bool,
        /// Also find similar photos (JPEG, PNG): resized or re-saved copies of the same shot
        #[arg(long)]
        similar: bool,
        #[command(flatten)]
        clean: CleanFlags,
    },
    /// Write a scan as a Markdown or HTML report (nothing is deleted)
    Report {
        #[command(flatten)]
        filters: Filters,
        /// md or html [default: from the file name, else md]
        #[arg(long)]
        format: Option<String>,
        /// Write to this file instead of printing
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Replace folder names with folder-1, folder-2, ...
        #[arg(long)]
        anonymize: bool,
    },
    /// Watch free space live and see which folders grow
    Watch {
        /// Folder whose subfolders to watch [default: your home folder]
        path: Option<PathBuf>,
    },
    /// Notify when free space drops below a threshold
    Alert {
        /// Threshold, e.g. 20GB
        #[arg(long, default_value = "20GB", value_parser = parse_size)]
        below: u64,
        /// Print only; don't show a desktop notification
        #[arg(long)]
        no_notify: bool,
    },
    /// Put back what the last clean moved to the Trash
    Undo {
        /// List recent cleans that can be undone
        #[arg(long)]
        list: bool,
        /// Undo this clean instead of the last one (id from --list)
        #[arg(long)]
        id: Option<u64>,
        /// Don't ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// Show which folders grew or shrank since an earlier scan
    Diff {
        /// Compare with the newest scan at least this old
        #[arg(long, default_value = "7d", value_parser = parse_duration)]
        since: Duration,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Pack a project into <name>.tar.zst (without build output), check it, then remove the folder
    Archive {
        /// The project folder
        path: PathBuf,
        /// Don't ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// Unpack a <name>.tar.zst made by `diskdiet archive` next to it, then remove it
    Unarchive {
        /// The .tar.zst file
        file: PathBuf,
    },
    /// Run as an MCP server on stdin/stdout (for AI assistants)
    Mcp,
    /// Show how much space diskdiet has freed so far
    Stats {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage ~/.config/diskdiet/config.toml
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Run diskdiet automatically in the background (launchd / systemd)
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
}

#[derive(Args, Clone)]
struct Filters {
    /// Folders to search for project artifacts [default: config `paths`, else current folder]
    paths: Vec<PathBuf>,
    /// Only include projects untouched for at least this long (e.g. 30d, 2w)
    #[arg(long, value_parser = parse_duration)]
    older_than: Option<Duration>,
    /// Ignore anything smaller than this (e.g. 50MB) [default: 1MB]
    #[arg(long, value_parser = parse_size)]
    min_size: Option<u64>,
    /// Skip project folders (node_modules, target, ...)
    #[arg(long)]
    no_projects: bool,
    /// Skip global caches (npm, cargo, Xcode, ...)
    #[arg(long)]
    no_caches: bool,
    /// Skip Docker
    #[arg(long)]
    no_docker: bool,
    /// Also look for big files in Downloads, Desktop, Documents and Movies
    #[arg(long)]
    big: bool,
    /// Don't check git status of projects
    #[arg(long)]
    no_git: bool,
    /// Skip downloaded AI models (Ollama, Hugging Face, LM Studio, ...)
    #[arg(long)]
    no_ai: bool,
    /// Skip AI coding tools (Claude Code, Codex, opencode, Cursor, ...)
    #[arg(long)]
    no_ai_tools: bool,
    /// Also list apps you haven't opened in a while and leftovers of deleted apps (macOS)
    #[arg(long)]
    apps: bool,
    /// Also look for duplicate files in Downloads, Desktop, Documents, Pictures and Movies
    #[arg(long)]
    dupes: bool,
    /// Also list iOS backups, Mail and Messages attachments and Time Machine snapshots (macOS)
    #[arg(long)]
    personal: bool,
    /// Also list virtual machines you haven't started in a while
    #[arg(long)]
    vms: bool,
    /// Also list installers in Downloads whose app is installed (macOS may ask for permission)
    #[arg(long)]
    installers: bool,
    /// Also list old screenshots and screen recordings (macOS may ask for permission)
    #[arg(long)]
    screenshots: bool,
}

#[derive(Args, Clone, Default)]
struct CleanFlags {
    /// Don't ask: delete everything that is safe to delete automatically
    #[arg(short, long)]
    yes: bool,
    /// Only show what `--yes` would delete
    #[arg(long)]
    dry_run: bool,
    /// Move to Trash instead of deleting permanently
    #[arg(long)]
    trash: bool,
    /// Full-screen picker (arrow keys + space)
    #[arg(long)]
    tui: bool,
    /// Wipe caches even when a smarter prune command exists
    #[arg(long)]
    wipe_caches: bool,
    /// Docker (with --yes): also remove tagged images no container uses
    #[arg(long)]
    docker_all: bool,
    /// Docker (with --yes): also remove unused volumes (may delete database data!)
    #[arg(long)]
    docker_volumes: bool,
    /// Show a desktop notification when done, if 100 MB or more was freed
    #[arg(long)]
    notify: bool,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Create a commented config file
    Init,
    /// Print the config file location
    Path,
    /// Print the current config file
    Show,
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install scheduled jobs: periodic cleanup and (optionally) a low-space alert
    Install {
        /// Folders to search [default: your home folder]
        paths: Vec<PathBuf>,
        /// How often to clean
        #[arg(long, default_value = "7d", value_parser = parse_duration)]
        every: Duration,
        /// Only clean projects untouched for this long
        #[arg(long, default_value = "14d")]
        older_than: String,
        /// Also prune Docker (stopped containers, dangling images, build cache)
        #[arg(long)]
        with_docker: bool,
        /// Leave global caches alone
        #[arg(long)]
        no_caches: bool,
        /// Move to Trash instead of deleting
        #[arg(long)]
        trash: bool,
        /// Also notify when free space drops below this (e.g. 20GB)
        #[arg(long)]
        alert_below: Option<String>,
        /// How often to check free space
        #[arg(long, default_value = "1h", value_parser = parse_duration)]
        alert_every: Duration,
        /// Clean what `clean --yes` would when the disk will be full within this long (e.g. 7d)
        #[arg(long)]
        clean_before_full: Option<String>,
    },
    /// Remove the scheduled jobs
    Uninstall,
    /// Show whether the scheduled jobs are installed
    Status,
}

fn home() -> Result<PathBuf> {
    dirs::home_dir().context("could not determine home directory")
}

fn spinner() -> ProgressBar {
    let pb = if io::stderr().is_terminal() {
        ProgressBar::new_spinner()
    } else {
        ProgressBar::hidden()
    };
    pb.set_style(ProgressStyle::with_template("{spinner:.cyan} {msg}").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));
    pb.set_message("Scanning…");
    pb
}

impl Filters {
    fn options(&self, cfg: &Config, home: &Path) -> Result<Options> {
        let mut o = Options::from_config(cfg, home);
        if !self.paths.is_empty() {
            o.paths = self.paths.clone();
        }
        if o.paths.is_empty() {
            o.paths = vec![std::env::current_dir()?];
        }
        for p in &o.paths {
            if !p.exists() {
                bail!("path not found: {}", p.display());
            }
        }
        if self.older_than.is_some() {
            o.older_than = self.older_than;
        }
        if let Some(m) = self.min_size {
            o.min_size = m;
        }
        o.projects = !self.no_projects;
        o.caches = !self.no_caches;
        o.docker = !self.no_docker;
        o.big = self.big;
        o.git = !self.no_git;
        o.ai_models = !self.no_ai;
        o.ai_tools = !self.no_ai_tools;
        o.apps = self.apps;
        o.dupes = self.dupes;
        o.personal = self.personal;
        o.vms = self.vms;
        o.installers = self.installers || cfg.installers;
        o.screenshots = self.screenshots || cfg.screenshots;
        Ok(o)
    }
}

fn gather(opts: &Options, cfg: &Config, home: &Path) -> Vec<Item> {
    gather_scan(opts, cfg, home).items
}

fn gather_scan(opts: &Options, cfg: &Config, home: &Path) -> engine::Scan {
    let pb = spinner();
    let mut scan = engine::gather(opts, cfg, home, &|m| pb.set_message(m.to_string()));
    pb.finish_and_clear();
    diskdiet::diff::save(&scan.folders);
    for w in std::mem::take(&mut scan.warnings) {
        eprintln!("  {} {w}", style("warning:").yellow());
    }
    if scan.needs_access {
        eprintln!(
            "  {} some personal folders need Full Disk Access for your terminal (System Settings → Privacy & Security)",
            style("note:").cyan()
        );
    }
    scan
}

/// Reclaimable bytes per category, for the space history.
fn by_category(items: &[Item]) -> std::collections::BTreeMap<String, u64> {
    let mut m = std::collections::BTreeMap::new();
    for i in items {
        *m.entry(i.category().label().to_string()).or_insert(0) += i.size;
    }
    m
}

fn print_docker_disk(d: &docker::DiskFile) {
    println!();
    println!(
        "{} Docker's disk file holds {} but Docker only uses {}. ~{} is stuck.",
        style("note:").cyan(),
        human_bytes(d.on_disk),
        human_bytes(d.used),
        style(human_bytes(d.stuck())).bold()
    );
    for a in d.advice() {
        println!("  · {a}");
    }
}

fn smart(cfg: &Config, flags: &CleanFlags) -> bool {
    !flags.wipe_caches && cfg.smart_caches.unwrap_or(true)
}

fn rows(items: &[Item], home: &Path, smart: bool) -> Vec<picker::Row> {
    items
        .iter()
        .map(|i| picker::Row {
            kind: i.kind_label(),
            age: i.age_label(),
            size: i.size,
            size_label: human_bytes(i.size),
            label: i.label(home),
            note: i.note(smart),
            selected: i.default_selected(),
        })
        .collect()
}

fn header(title: &str, home: &Path, items: &[Item]) {
    let total: u64 = items.iter().map(|i| i.size).sum();
    println!();
    println!(
        "{} {}",
        style(format!("diskdiet {title}")).bold(),
        style(" beta ").black().on_yellow()
    );
    let free = free_space(home)
        .map(human_bytes)
        .unwrap_or_else(|| "?".into());
    println!(
        "{}",
        style(format!(
            "{free} free on disk. Found {} item(s), ~{} reclaimable.",
            items.len(),
            human_bytes(total)
        ))
        .dim()
    );
    println!();
}

fn print_list(rows: &[picker::Row], only_selected: bool) {
    for (i, r) in rows.iter().enumerate() {
        if only_selected && !r.selected {
            continue;
        }
        println!(
            "  {:>3}  {:<13} {:>6}  {:>10}  {}{}",
            i + 1,
            r.kind,
            r.age,
            r.size_label,
            r.label,
            picker::note(r)
        );
    }
}

fn cmd_scan(filters: Filters, json: bool) -> Result<()> {
    let home = home()?;
    let cfg = Config::load(&home)?;
    let opts = filters.options(&cfg, &home)?;
    let scan = gather_scan(&opts, &cfg, &home);
    let items = scan.items;
    diskdiet::forecast::record(by_category(&items));
    let smart = cfg.smart_caches.unwrap_or(true);
    if json {
        let policy = AutoPolicy::default();
        let out = serde_json::json!({
            "version": diskdiet::VERSION,
            "free_space": free_space(&home),
            "reclaimable": items.iter().map(|i| i.size).sum::<u64>(),
            "auto_reclaimable": items.iter().filter(|i| i.auto_selected(policy)).map(|i| i.size).sum::<u64>(),
            "needs_full_disk_access": scan.needs_access,
            "items": items.iter().map(|i| i.to_json(&home, smart)).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    header("scan", &home, &items);
    if items.is_empty() {
        println!("Nothing to clean. Your storage is already lean 🥗");
        return Ok(());
    }
    print_list(&rows(&items, &home, smart), false);
    println!();
    println!(
        "Run {} to choose what to delete.",
        style("diskdiet clean").cyan()
    );
    if opts.docker
        && items
            .iter()
            .any(|i| i.category() == engine::Category::Docker)
    {
        if let Ok(rows) = docker::usage() {
            println!();
            println!("{}", style("Docker summary").bold());
            for r in rows {
                println!(
                    "  {:<15} {:>10}  reclaimable {}",
                    r.kind, r.size, r.reclaimable
                );
            }
        }
    }
    if let Some(d) = &scan.docker_disk {
        print_docker_disk(d);
    }
    Ok(())
}

fn confirm(prompt: &str) -> Result<bool> {
    let term = console::Term::stdout();
    write!(&term, "  {prompt} [y/N]: ")?;
    term.flush()?;
    let s = term.read_line()?;
    Ok(matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Returns the bytes freed or moved to the Trash.
fn run_clean(title: &str, opts: Options, cfg: &Config, home: &Path, f: CleanFlags) -> Result<u64> {
    let started = Instant::now();
    let mut opts = opts;
    if f.yes || f.dry_run {
        // Nothing they find is ever removed automatically, and they read
        // folders macOS asks permission for: don't look.
        opts.installers = false;
        opts.screenshots = false;
    }
    if f.yes {
        println!(
            "diskdiet {} run at unix time {}",
            diskdiet::VERSION,
            now_secs()
        );
    }
    let smart = smart(cfg, &f);
    let trash = f.trash || cfg.trash;
    let items = gather(&opts, cfg, home);
    header(title, home, &items);
    if items.is_empty() {
        println!("Nothing to clean. Your storage is already lean 🥗");
        return Ok(0);
    }

    let policy = AutoPolicy {
        docker_all: f.docker_all,
        docker_volumes: f.docker_volumes,
    };
    let mut rows = rows(&items, home, smart);
    let chosen: Vec<&Item> = if f.yes || f.dry_run {
        for (row, item) in rows.iter_mut().zip(&items) {
            row.selected = item.auto_selected(policy);
        }
        print_list(&rows, true);
        if !rows.iter().any(|r| r.selected) {
            println!("  Nothing here is removed automatically (big files, Trash, risky Docker items and dirty projects always need you to pick them).");
        }
        println!();
        if f.dry_run {
            println!("Dry run: nothing was deleted.");
            return Ok(0);
        }
        items.iter().filter(|i| i.auto_selected(policy)).collect()
    } else {
        if !io::stdin().is_terminal() {
            bail!("not running in a terminal; pass --yes to clean without asking or --dry-run to preview");
        }
        let use_tui = f.tui || cfg.picker.as_deref() == Some("tui");
        let picked = if use_tui {
            tui::pick(&mut rows, &format!("diskdiet {title} (beta)"))?
        } else {
            picker::pick(&mut rows)?
        };
        if picked.is_none() {
            println!("Cancelled. Nothing was deleted.");
            return Ok(0);
        }
        let chosen: Vec<&Item> = items
            .iter()
            .zip(&rows)
            .filter(|(_, r)| r.selected)
            .map(|(i, _)| i)
            .collect();
        if chosen.is_empty() {
            println!("Nothing selected. Nothing was deleted.");
            return Ok(0);
        }
        let bytes: u64 = chosen.iter().map(|i| i.size).sum();
        println!();
        let verb = if trash { "Move to Trash" } else { "Delete" };
        if !confirm(&format!(
            "{verb} {} item(s), ~{}?",
            chosen.len(),
            human_bytes(bytes)
        ))? {
            println!("Cancelled. Nothing was deleted.");
            return Ok(0);
        }
        chosen
    };

    let before = free_space(home);
    let pb = if io::stderr().is_terminal() {
        ProgressBar::new(chosen.len() as u64)
    } else {
        ProgressBar::hidden()
    };
    pb.set_style(ProgressStyle::with_template("  {bar:30.green/dim} {pos}/{len}").unwrap());
    let outcome = engine::delete(
        &chosen,
        home,
        DeleteOptions {
            trash,
            smart_caches: smart,
        },
        &|done, _| pb.set_position(done as u64),
    );
    pb.finish_and_clear();

    for e in &outcome.errors {
        eprintln!("  {} {e}", style("warning:").yellow());
    }
    for n in &outcome.notes {
        println!("  {} {n}", style("note:").cyan());
    }
    let source = if f.yes { "auto" } else { "cli" };
    let _ = stats::record(
        outcome.freed,
        outcome.trashed,
        outcome.removed as u64,
        source,
    );
    let can_undo = !outcome.undo.is_empty();
    if let Err(e) = undo::record(outcome.undo, source) {
        eprintln!(
            "  {} couldn't save undo info: {e:#}",
            style("warning:").yellow()
        );
    }

    println!();
    println!(
        "  {} freed ~{}",
        style("Done!").green().bold(),
        style(human_bytes(outcome.freed)).bold()
    );
    if outcome.trashed > 0 {
        println!(
            "  Moved ~{} to the Trash. Empty the Trash to get that space back.",
            human_bytes(outcome.trashed)
        );
        if can_undo {
            println!(
                "  Changed your mind? {} puts it all back.",
                style("diskdiet undo").cyan()
            );
        }
    }
    let after = free_space(home);
    let total = outcome.freed + outcome.trashed;
    if f.notify && cfg.notify_after_clean.unwrap_or(true) && total >= NOTIFY_MIN {
        let body = match (before, after) {
            (Some(b), Some(a)) => format!("{} → {} free", human_bytes(b), human_bytes(a)),
            _ => format!("{} item(s) cleaned", outcome.removed),
        };
        let _ = alert::notify(&format!("Disk Diet freed {}", human_bytes(total)), &body);
    }
    if let (Some(b), Some(after)) = (before, after) {
        println!(
            "  Free space: {} → {}",
            human_bytes(b),
            style(human_bytes(after)).green().bold()
        );
    }
    let all_time = stats::load().total_freed;
    if all_time > 0 {
        println!(
            "  {}",
            style(format!(
                "All-time freed with diskdiet: {}",
                human_bytes(all_time)
            ))
            .dim()
        );
    }
    if f.yes {
        println!("  Took {:.1}s", started.elapsed().as_secs_f64());
    }
    Ok(total)
}

/// Background cleans only notify when they made a real difference.
const NOTIFY_MIN: u64 = 100 * 1024 * 1024;

fn only(opts: &mut Options, projects: bool, caches: bool, docker: bool, big: bool) {
    opts.projects = projects;
    opts.caches = caches;
    opts.docker = docker;
    opts.big = big;
    opts.ai_models = false;
    opts.ai_tools = false;
}

fn cmd_clean(filters: Filters, f: CleanFlags) -> Result<()> {
    let home = home()?;
    let cfg = Config::load(&home)?;
    let opts = filters.options(&cfg, &home)?;
    run_clean("clean", opts, &cfg, &home, f).map(|_| ())
}

fn cmd_big(paths: Vec<PathBuf>, min_size: Option<u64>, f: CleanFlags) -> Result<()> {
    let home = home()?;
    let cfg = Config::load(&home)?;
    let mut opts = Options::from_config(&cfg, &home);
    only(&mut opts, false, false, false, true);
    if !paths.is_empty() {
        opts.big_paths = paths;
    }
    if let Some(m) = min_size {
        opts.big_min_size = m;
    }
    run_clean("big files", opts, &cfg, &home, f).map(|_| ())
}

fn cmd_docker(prune: bool, f: CleanFlags) -> Result<()> {
    if !docker::available() {
        bail!("Docker is not running (or the docker CLI is not installed)");
    }
    let home = home()?;
    let cfg = Config::load(&home)?;
    let disk = docker::disk_file(&home).filter(|d| d.worth_reporting());
    if !prune {
        let mut opts = Options::from_config(&cfg, &home);
        only(&mut opts, false, false, true, false);
        opts.min_size = 0;
        let res = run_clean("docker", opts, &cfg, &home, f).map(|_| ());
        if let Some(d) = &disk {
            print_docker_disk(d);
        }
        return res;
    }
    println!();
    println!("{}", style("Docker disk usage").bold());
    for r in docker::usage()? {
        println!(
            "  {:<15} {:>10}  reclaimable {}",
            r.kind, r.size, r.reclaimable
        );
    }
    println!();
    let mut what = vec!["stopped containers", "unused networks"];
    what.push(if f.docker_all {
        "ALL unused images, ALL build cache"
    } else {
        "dangling images, dangling build cache"
    });
    if f.docker_volumes {
        what.push("UNUSED VOLUMES");
    }
    println!("  Will remove: {}", what.join(", "));
    if !f.yes && !confirm("Continue?")? {
        println!("Cancelled.");
        return Ok(());
    }
    docker::prune(f.docker_all, f.docker_volumes)?;
    if cfg!(target_os = "macos") {
        println!();
        println!(
            "{}",
            style("Tip: Docker Desktop's disk image may take a moment to shrink. If it doesn't, use Docker Desktop → Troubleshoot → Clean / Purge data.").dim()
        );
    }
    Ok(())
}

fn cmd_dupes(
    paths: Vec<PathBuf>,
    min_size: Option<u64>,
    list: bool,
    similar: bool,
    f: CleanFlags,
) -> Result<()> {
    let home = home()?;
    let cfg = Config::load(&home)?;
    let mut opts = Options::from_config(&cfg, &home);
    only(&mut opts, false, false, false, false);
    opts.dupes = true;
    opts.similar = similar;
    if !paths.is_empty() {
        opts.dupes_paths = paths;
    }
    if let Some(m) = min_size {
        opts.dupes_min_size = m;
    }
    if list {
        let pb = spinner();
        pb.set_message("Looking for duplicate files…");
        let mut sets = diskdiet::dupes::find(&opts.dupes_paths, opts.dupes_min_size);
        if similar {
            pb.set_message("Looking for similar photos…");
            let exact = sets
                .iter()
                .flat_map(|s| s.files.iter().map(|f| f.path.clone()))
                .collect();
            sets.extend(diskdiet::dupes::similar(
                &opts.dupes_paths,
                opts.dupes_min_size,
                opts.similar_distance,
                &exact,
            ));
        }
        pb.finish_and_clear();
        if sets.is_empty() {
            println!("No duplicate files found.");
            return Ok(());
        }
        let wasted: u64 = sets.iter().map(|s| s.wasted()).sum();
        println!(
            "{} set(s) of identical files{}, {} in extra copies.\n",
            sets.len(),
            if similar { " or similar photos" } else { "" },
            style(human_bytes(wasted)).bold()
        );
        for s in &sets {
            println!("{}", style(human_bytes(s.files[0].size)).bold());
            for (i, f) in s.files.iter().enumerate() {
                let tag = if i == 0 {
                    style("keep").green()
                } else {
                    style("copy").dim()
                };
                println!("  {tag}  {}", diskdiet::util::pretty_path(&f.path, &home));
            }
        }
        return Ok(());
    }
    run_clean("duplicates", opts, &cfg, &home, f).map(|_| ())
}

fn cmd_report(
    filters: Filters,
    format: Option<String>,
    output: Option<PathBuf>,
    anonymize: bool,
) -> Result<()> {
    use diskdiet::report;
    let home = home()?;
    let cfg = Config::load(&home)?;
    let opts = filters.options(&cfg, &home)?;
    let fmt = match format.as_deref() {
        Some(f) => report::Format::parse(f).context("--format must be md or html")?,
        None => output
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| report::Format::parse(&e.to_string_lossy()))
            .unwrap_or(report::Format::Markdown),
    };
    let scan = gather_scan(&opts, &cfg, &home);
    let text = report::render(
        &scan.items,
        &home,
        &report::Options {
            format: fmt,
            anonymize,
            disk: diskdiet::util::disk_space(&home),
            host_label: if cfg!(target_os = "macos") {
                "Mac"
            } else {
                "Computer"
            }
            .into(),
        },
    );
    match output {
        Some(p) => {
            std::fs::write(&p, text).with_context(|| p.display().to_string())?;
            println!("Wrote {}", p.display());
        }
        None => print!("{text}"),
    }
    Ok(())
}

fn cmd_watch(path: Option<PathBuf>) -> Result<()> {
    let root = match path {
        Some(p) => p,
        None => home()?,
    };
    if !root.is_dir() {
        bail!("not a folder: {}", root.display());
    }
    if !io::stdout().is_terminal() {
        bail!("watch needs a terminal");
    }
    watch::run(&root)?;
    Ok(())
}

fn cmd_alert(below: u64, no_notify: bool) -> Result<()> {
    let home = home()?;
    diskdiet::forecast::record(Default::default());
    match alert::check(&home, below, !no_notify)? {
        alert::Check::Ok(free) => println!(
            "OK: {} free (alert below {}).",
            human_bytes(free),
            human_bytes(below)
        ),
        alert::Check::Low(free) => println!(
            "LOW: only {} free (alert below {}).",
            human_bytes(free),
            human_bytes(below)
        ),
    }
    clean_before_full(&home, below, !no_notify)
}

/// `clean_before_full`: when the disk will be full sooner than that, clean
/// what `clean --yes` would (with the clean job's settings, else caches
/// only) and say what happened. At most once a day.
fn clean_before_full(home: &Path, below: u64, send: bool) -> Result<()> {
    let cfg = Config::load(home)?;
    let Some(window) = cfg.clean_before_full.as_deref() else {
        return Ok(());
    };
    let window = parse_duration(window).map_err(anyhow::Error::msg)?;
    let samples = diskdiet::forecast::load();
    let recent = diskdiet::forecast::recent(&samples, 30, now_secs());
    let Some(days) = diskdiet::forecast::forecast(&recent, below).and_then(|f| f.days_left) else {
        return Ok(());
    };
    if days * 86_400.0 > window.as_secs_f64() {
        return Ok(());
    }
    let marker = dirs::data_dir().map(|d| d.join("diskdiet/before-full"));
    let last: u64 = marker
        .as_ref()
        .and_then(|m| std::fs::read_to_string(m).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if now_secs().saturating_sub(last) < 86_400 {
        return Ok(());
    }
    if let Some(m) = &marker {
        let _ = std::fs::create_dir_all(m.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::write(m, now_secs().to_string());
    }
    let when = diskdiet::forecast::describe_days(days);
    println!("Disk full in {when}: cleaning what is safe to clean.");
    let mut opts = Options::from_config(&cfg, home);
    let mut trash = cfg.trash;
    match service::read(home, "clean").and_then(|j| service::CleanPlan::from_args(&j.args, j.every))
    {
        Some(plan) => {
            opts.paths = plan.paths;
            opts.older_than = parse_duration(&plan.older_than).ok();
            opts.docker = plan.docker;
            opts.caches = plan.caches;
            opts.projects = !opts.paths.is_empty();
            trash |= plan.trash;
        }
        // No clean job: caches only, so nothing walks your folders.
        None => {
            opts.projects = false;
            opts.docker = false;
        }
    }
    let flags = CleanFlags {
        yes: true,
        trash,
        ..Default::default()
    };
    let total = run_clean("clean before full", opts, &cfg, home, flags)?;
    if send {
        let _ = if total > 0 {
            alert::notify(
                &format!("Disk Diet cleaned {}", human_bytes(total)),
                &format!("Your disk was on track to be full in {when}."),
            )
        } else {
            alert::notify(
                &format!("Disk Diet: disk full in {when}"),
                "Nothing was safe to clean automatically. Open Disk Diet to pick what to remove.",
            )
        };
    }
    Ok(())
}

fn cmd_diff(since: Duration, json: bool) -> Result<()> {
    let days = since.as_secs() / 86_400;
    let snaps = diskdiet::diff::load();
    let picked = diskdiet::diff::pick(&snaps, days);
    let changes = picked
        .map(|(a, b)| diskdiet::diff::diff(a, b))
        .unwrap_or_default();
    if json {
        let out = serde_json::json!({
            "since_days": days,
            "from": picked.map(|(a, _)| a.at),
            "to": picked.map(|(_, b)| b.at),
            "folders": changes,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    let Some((from, to)) = picked else {
        println!(
            "Not enough history yet: needs scans on at least two days (`diskdiet scan` saves one)."
        );
        return Ok(());
    };
    let home = home()?;
    println!();
    println!(
        "{} {}",
        style("diskdiet diff").bold(),
        style(format!(
            "· {} → {}",
            diskdiet::util::date_string(from.at),
            diskdiet::util::date_string(to.at)
        ))
        .dim()
    );
    if changes.is_empty() {
        println!("  Nothing changed in the folders scanned both times.");
    }
    for c in diskdiet::diff::collapse(changes).iter().take(30) {
        let sign = if c.change >= 0 { "+" } else { "-" };
        let amount = format!("{sign}{}", human_bytes(c.change.unsigned_abs()));
        let amount = if c.change >= 0 {
            style(amount).yellow()
        } else {
            style(amount).green()
        };
        println!(
            "  {:>11}  {}  {}",
            amount,
            diskdiet::util::pretty_path(&c.path, &home),
            style(format!(
                "{} → {}",
                human_bytes(c.before),
                human_bytes(c.after)
            ))
            .dim()
        );
    }
    println!();
    Ok(())
}

fn cmd_archive(path: PathBuf, yes: bool) -> Result<()> {
    let home = home()?;
    let cfg = Config::load(&home)?;
    let project = path
        .canonicalize()
        .with_context(|| format!("path not found: {}", path.display()))?;
    if cfg.is_protected(&project, &home) {
        bail!("{} is protected in your config", project.display());
    }
    let out_dir = cfg
        .archive_dir
        .as_deref()
        .map(|d| diskdiet::util::expand_tilde(d, &home));
    let dest = diskdiet::archive::archive_path(&project, out_dir.as_deref())
        .context("can't name the archive")?;
    let before = diskdiet::util::dir_size(&project);
    println!(
        "  Pack {} ({}) into {}, check it, then remove the folder.",
        diskdiet::util::pretty_path(&project, &home),
        human_bytes(before),
        diskdiet::util::pretty_path(&dest, &home)
    );
    if !yes {
        if !io::stdin().is_terminal() {
            bail!("not running in a terminal; pass --yes to archive without asking");
        }
        if !confirm("Continue?")? {
            println!("Cancelled.");
            return Ok(());
        }
    }
    let packed = diskdiet::archive::archive(&project, out_dir.as_deref(), &cfg.rules)?;
    let size = std::fs::metadata(&packed.archive)
        .map(|m| m.len())
        .unwrap_or(0);
    let freed = before.saturating_sub(size);
    let _ = stats::record(freed, 0, 1, "archive");
    if let Err(e) = undo::record_archive(&packed.archive, &project, before) {
        eprintln!(
            "  {} couldn't save undo info: {e:#}",
            style("warning:").yellow()
        );
    }
    println!(
        "  {} {} files in {} ({}), freed ~{}. {} unpacks it.",
        style("Done!").green().bold(),
        packed.files,
        diskdiet::util::pretty_path(&packed.archive, &home),
        human_bytes(size),
        style(human_bytes(freed)).bold(),
        style("diskdiet undo").cyan()
    );
    Ok(())
}

fn cmd_unarchive(file: PathBuf) -> Result<()> {
    let file = file
        .canonicalize()
        .with_context(|| format!("not found: {}", file.display()))?;
    let dest = file.parent().context("no parent folder")?;
    let target = diskdiet::archive::unpack(&file, dest)?;
    println!(
        "  {} unpacked {}",
        style("Done!").green().bold(),
        target.display()
    );
    Ok(())
}

fn ago(at: u64) -> String {
    let s = now_secs().saturating_sub(at);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

fn cmd_undo(list: bool, id: Option<u64>, yes: bool) -> Result<()> {
    let log = undo::load();
    if list {
        let cleans: Vec<_> = log.cleans.iter().rev().collect();
        if cleans.is_empty() {
            println!("Nothing to undo. Only cleans that used the Trash (--trash) can be undone.");
            return Ok(());
        }
        println!();
        println!(
            "  {:<12} {:<10} {:>10}  {:>6}  via",
            "id", "when", "size", "items"
        );
        for c in cleans {
            let left = c.pending().count() + c.pending_archives().count();
            let status = if left == 0 {
                style("restored or gone".to_string()).dim()
            } else {
                style(format!("{left}")).bold()
            };
            println!(
                "  {:<12} {:<10} {:>10}  {:>6}  {}",
                c.at,
                ago(c.at),
                if left == 0 {
                    "-".to_string()
                } else {
                    human_bytes(c.pending_size())
                },
                status,
                c.source
            );
        }
        println!();
        return Ok(());
    }
    let clean = match id {
        Some(id) => log
            .cleans
            .into_iter()
            .find(|c| c.at == id)
            .with_context(|| format!("no clean with id {id} (see `diskdiet undo --list`)"))?,
        None => match undo::last_restorable() {
            Some(c) => c,
            None => {
                println!(
                    "Nothing to undo. Only cleans that used the Trash (--trash) can be undone."
                );
                return Ok(());
            }
        },
    };
    if !clean.can_restore() {
        println!("Everything from that clean is already back (or gone from the Trash).");
        return Ok(());
    }
    let labels = clean.pending_labels();
    println!();
    println!(
        "{} {}",
        style("diskdiet undo").bold(),
        style(format!("· clean from {}", ago(clean.at))).dim()
    );
    for l in &labels {
        println!("  {l}");
    }
    println!();
    if !yes {
        if !io::stdin().is_terminal() {
            bail!("not running in a terminal; pass --yes to restore without asking");
        }
        if !confirm(&format!(
            "Put back {} item(s), ~{} from the Trash?",
            labels.len(),
            human_bytes(clean.pending_size())
        ))? {
            println!("Cancelled.");
            return Ok(());
        }
    }
    let out = undo::restore(clean.at, &|_, _| {})?;
    for s in &out.skipped {
        eprintln!("  {} couldn't restore {s}", style("warning:").yellow());
    }
    println!(
        "  {} put back {} path(s){}",
        style("Done!").green().bold(),
        out.restored,
        if out.bytes > 0 {
            format!(", ~{}", human_bytes(out.bytes))
        } else {
            String::new()
        }
    );
    Ok(())
}

fn cmd_stats(json: bool) -> Result<()> {
    let s = stats::load();
    if json {
        println!("{}", serde_json::to_string_pretty(&s)?);
        return Ok(());
    }
    println!();
    println!("{}", style("diskdiet stats").bold());
    println!(
        "  Freed:   {}",
        style(human_bytes(s.total_freed)).green().bold()
    );
    if s.total_trashed > 0 {
        println!("  Trashed: {}", human_bytes(s.total_trashed));
    }
    println!("  Items:   {}", s.items_removed);
    println!("  Runs:    {}", s.runs);
    let samples = diskdiet::forecast::load();
    let home = home()?;
    let below = service::low_space_threshold(&home);
    let recent = diskdiet::forecast::recent(&samples, 30, now_secs());
    match diskdiet::forecast::forecast(&recent, below) {
        Some(f) if f.days_left.is_some() => println!(
            "  Trend:   using ~{} a day; below {} in {}",
            human_bytes(f.per_day as u64),
            human_bytes(below),
            style(diskdiet::forecast::describe_days(
                f.days_left.unwrap_or(0.0)
            ))
            .bold()
        ),
        Some(_) => println!("  Trend:   free space is steady or growing"),
        None => println!(
            "  Trend:   {}",
            style("not enough history yet (needs a few days of scans or the alert job)").dim()
        ),
    }
    let grew = diskdiet::forecast::growth(&samples, 7);
    if !grew.is_empty() {
        println!(
            "  Grew:    {}",
            grew.iter()
                .take(3)
                .map(|(c, b)| format!("{c} +{}", human_bytes(*b)))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !s.history.is_empty() {
        println!();
        println!("  {}", style("Recent runs").dim());
        let now = now_secs();
        for r in s.history.iter().rev().take(10) {
            let ago = now.saturating_sub(r.at) / 86_400;
            println!(
                "  {:>4}d ago  {:>10}  {:>4} item(s)  via {}",
                ago,
                human_bytes(r.freed + r.trashed),
                r.items,
                r.source
            );
        }
    }
    if let Some(p) = stats::path() {
        println!();
        println!("  {}", style(p.display()).dim());
    }
    Ok(())
}

fn cmd_config(action: ConfigCmd) -> Result<()> {
    let home = home()?;
    match action {
        ConfigCmd::Init => {
            let p = Config::init(&home)?;
            println!("Created {}", p.display());
        }
        ConfigCmd::Path => println!("{}", config::path(&home).display()),
        ConfigCmd::Show => {
            let p = config::path(&home);
            if p.exists() {
                Config::load(&home)?; // validate
                print!("{}", std::fs::read_to_string(&p)?);
            } else {
                println!(
                    "No config yet. Run `diskdiet config init` to create {}",
                    p.display()
                );
            }
        }
    }
    Ok(())
}

fn cmd_service(action: ServiceCmd) -> Result<()> {
    let home = home()?;
    match action {
        ServiceCmd::Install {
            paths,
            every,
            older_than,
            with_docker,
            no_caches,
            trash,
            alert_below,
            alert_every,
            clean_before_full,
        } => {
            parse_duration(&older_than).map_err(anyhow::Error::msg)?;
            let paths = if paths.is_empty() {
                vec![home.clone()]
            } else {
                paths
            };
            let paths = paths
                .into_iter()
                .map(|p| {
                    p.canonicalize()
                        .with_context(|| format!("path not found: {}", p.display()))
                })
                .collect::<Result<Vec<_>>>()?;
            let plan = service::CleanPlan {
                paths,
                every,
                older_than,
                docker: with_docker,
                caches: !no_caches,
                trash,
                notify: true,
            };
            service::install(&home, &plan.job())?;
            if let Some(d) = &clean_before_full {
                parse_duration(d).map_err(anyhow::Error::msg)?;
                config::set_str(&home, "clean_before_full", Some(d))?;
            }
            // Cleaning before full runs from the alert job: make sure there is one.
            let alert_below = match (alert_below, &clean_before_full) {
                (Some(b), _) => Some(b),
                (None, Some(_)) if service::read(&home, "alert").is_none() => Some("20GB".into()),
                _ => None,
            };
            if let Some(below) = alert_below {
                parse_size(&below).map_err(anyhow::Error::msg)?;
                service::install(
                    &home,
                    &service::Job {
                        name: "alert",
                        every: alert_every,
                        args: vec!["alert".into(), "--below".into(), below],
                    },
                )?;
            }
            Ok(())
        }
        ServiceCmd::Uninstall => service::uninstall(&home),
        ServiceCmd::Status => service::status(&home),
    }
}

fn main() {
    diskdiet::util::augment_path();
    let cli = Cli::parse();
    let res = match cli.cmd {
        Cmd::Scan { filters, json } => cmd_scan(filters, json),
        Cmd::Clean { filters, clean } => cmd_clean(filters, clean),
        Cmd::Big {
            paths,
            min_size,
            clean,
        } => cmd_big(paths, min_size, clean),
        Cmd::Docker { prune, clean } => cmd_docker(prune, clean),
        Cmd::Dupes {
            paths,
            min_size,
            list,
            similar,
            clean,
        } => cmd_dupes(paths, min_size, list, similar, clean),
        Cmd::Report {
            filters,
            format,
            output,
            anonymize,
        } => cmd_report(filters, format, output, anonymize),
        Cmd::Watch { path } => cmd_watch(path),
        Cmd::Alert { below, no_notify } => cmd_alert(below, no_notify),
        Cmd::Undo { list, id, yes } => cmd_undo(list, id, yes),
        Cmd::Diff { since, json } => cmd_diff(since, json),
        Cmd::Archive { path, yes } => cmd_archive(path, yes),
        Cmd::Unarchive { file } => cmd_unarchive(file),
        Cmd::Mcp => {
            home().and_then(|h| diskdiet::mcp::serve(&h, io::stdin().lock(), io::stdout().lock()))
        }
        Cmd::Stats { json } => cmd_stats(json),
        Cmd::Config { action } => cmd_config(action),
        Cmd::Service { action } => cmd_service(action),
    };
    if let Err(e) = res {
        eprintln!("{} {e:#}", style("error:").red().bold());
        std::process::exit(1);
    }
}
