//! Things that aren't a cache folder or a project artifact but still pile up:
//! AI models, AI coding tools (caches, old versions, old chat history) and
//! Xcode / Android SDK leftovers.
//!
//! Scanning only reads the file system. Nothing here runs Xcode's tools
//! while scanning, because `xcrun` can pop up a system install prompt.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::Deserialize;
use walkdir::WalkDir;

use crate::scan::clear_dir_contents;
use crate::targets::is_artifact_name;
use crate::trashcan::{self, Trashed};
use crate::util::{dir_size, has_command};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    /// Downloaded AI models (Ollama, Hugging Face, ...).
    Model,
    /// AI coding tools: caches, old versions, chat history.
    Tool,
    /// Xcode and Android SDK leftovers, Homebrew, Linux packages.
    Dev,
    /// Extra copies of the same file.
    Dupe,
    /// Apps you don't use and what deleted apps left behind.
    App,
    /// Your own files: iOS backups, Mail and Messages, Time Machine snapshots.
    Personal,
    /// Merged git worktrees and branches.
    Git,
    /// Virtual machines and VM disk files.
    Vm,
    /// Old installers and screenshots.
    Files,
}

#[derive(Clone, Debug)]
pub enum Action {
    /// Delete these files or folders.
    Remove(Vec<PathBuf>),
    /// Move these to the Trash, even when the clean deletes permanently.
    Trash(Vec<PathBuf>),
    /// Empty these folders but keep them.
    Contents(Vec<PathBuf>),
    /// `ollama rm <name>` when Ollama is installed, else remove the manifest
    /// and the blobs no other model uses.
    Ollama {
        name: String,
        models: PathBuf,
        manifest: PathBuf,
    },
    /// `xcrun simctl <args>`.
    Simctl(Vec<String>),
    /// Run a tool, e.g. `brew autoremove` or `git worktree remove <dir>`.
    Command {
        program: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    },
    /// Nothing diskdiet will do itself; shows the command to run (needs sudo,
    /// or it's personal data).
    Report(String),
}

#[derive(Clone, Debug)]
pub struct Extra {
    pub group: Group,
    /// The app or tool, e.g. "Ollama", "Claude Code", "Android SDK".
    pub tool: &'static str,
    /// The row's name, e.g. "llama3.1:8b" or "Old versions (3)".
    pub name: String,
    /// Where it lives, or what it is.
    pub detail: String,
    pub action: Action,
    pub size: u64,
    pub selected: bool,
    /// May `clean --yes` and the background service remove it?
    pub auto: bool,
    /// Shown as a warning, e.g. "re-download needed".
    pub warn: Option<String>,
    pub modified: Option<SystemTime>,
    /// Refuse to touch it while this process runs.
    pub process: Option<&'static str>,
    pub reveal: Option<PathBuf>,
    /// Your own data (chat history), not a cache.
    pub history: bool,
    /// For a duplicate: the copy that is kept.
    pub twin: Option<PathBuf>,
}

impl Extra {
    /// What "Never show this again" stores in `skip_caches` when there's no path.
    pub fn hide_name(&self) -> String {
        format!("{}: {}", self.tool, self.name)
    }

    pub fn kind_label(&self) -> String {
        match self.group {
            Group::Model => "AI model".into(),
            Group::Tool if self.history => "AI history".into(),
            Group::Tool => "AI tool".into(),
            Group::Dupe => "duplicate".into(),
            Group::Dev | Group::App | Group::Personal | Group::Git | Group::Vm | Group::Files => {
                self.tool.into()
            }
        }
    }

    /// Only shown; diskdiet can't remove it itself.
    pub fn report_only(&self) -> bool {
        matches!(self.action, Action::Report(_))
    }

    /// A row with nothing selected, for the newer finders to fill in.
    pub fn row(
        group: Group,
        tool: &'static str,
        name: String,
        detail: String,
        action: Action,
    ) -> Self {
        Extra {
            group,
            tool,
            name,
            detail,
            action,
            size: 0,
            selected: false,
            auto: false,
            warn: None,
            modified: None,
            process: None,
            reveal: None,
            history: false,
            twin: None,
        }
    }

    fn busy(&self, running: &Running) -> bool {
        self.process.is_some_and(|p| running.has(p))
    }
}

#[derive(Clone, Copy)]
pub struct Find<'a> {
    pub models: bool,
    pub tools: bool,
    pub dev: bool,
    /// Chat history older than this counts.
    pub history_days: u32,
    /// Where to look for ComfyUI / Stable Diffusion web UI installs.
    pub roots: &'a [PathBuf],
}

pub fn find(home: &Path, f: Find) -> Vec<Extra> {
    let mut out = Vec::new();
    if f.models {
        out.extend(ollama(home));
        out.extend(model_folders(home));
        out.extend(image_models(f.roots));
    }
    if f.tools {
        out.extend(tool_caches(home));
        out.extend(history(home, f.history_days));
    }
    if f.dev {
        out.extend(device_support(home));
        out.extend(android(home));
        out.extend(gradle(home));
        out.extend(simulators(home));
    }
    let running = Running::now();
    for e in &mut out {
        if e.busy(&running) {
            e.selected = false;
            e.auto = false;
            let tool = e.tool;
            e.warn = Some(format!("close {tool} first"));
        }
    }
    out.retain(|e| e.size > 0);
    out
}

// ───────────────────────────── helpers ─────────────────────────────

pub(crate) fn mtime(p: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(p).ok()?.modified().ok()
}

/// Newest modification time of `p` and the entries directly inside it.
pub(crate) fn newest_mtime(p: &Path) -> Option<SystemTime> {
    let own = mtime(p);
    let inner = fs::read_dir(p)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max();
    own.max(inner)
}

pub(crate) fn size_of(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => dir_size(p),
        Ok(m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                m.blocks() * 512
            }
            #[cfg(not(unix))]
            m.len()
        }
        Err(_) => 0,
    }
}

pub(crate) fn subdirs(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(p)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !is_hidden(p))
        .collect();
    v.sort();
    v
}

pub(crate) fn files(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(p)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && !is_hidden(p))
        .collect();
    v.sort();
    v
}

pub(crate) fn is_hidden(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

pub(crate) fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// "36.0.0" < "36.1.0"; "android-34" < "android-35"; "gradle-8.9-bin" < "gradle-8.12-all".
pub fn version_key(s: &str) -> Vec<u64> {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Every version folder except the newest.
pub(crate) fn older_versions(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = dirs;
    dirs.sort_by_key(|p| version_key(&name(p)));
    dirs.pop();
    dirs
}

pub(crate) fn pretty(p: &Path, home: &Path) -> String {
    crate::util::pretty_path(p, home)
}

/// Running process names, read once per scan.
pub struct Running(HashSet<String>);

impl Running {
    pub fn now() -> Self {
        let out = Command::new("ps").args(["-axo", "args="]).output();
        let text = out
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        Running(parse_ps(&text))
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// Program names from `ps -axo args=`. Background helpers that stay
/// running all the time (like Claude Code's browser bridge) don't count.
fn parse_ps(text: &str) -> HashSet<String> {
    text.lines()
        .filter(|l| !l.contains("--chrome-native-host"))
        .filter_map(|l| {
            let exe = l.split_whitespace().next()?;
            Some(exe.rsplit('/').next()?.to_string())
        })
        .collect()
}

// ───────────────────────────── AI models ─────────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
struct Manifest {
    config: Option<Layer>,
    layers: Vec<Layer>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct Layer {
    digest: String,
}

fn ollama_dir(home: &Path) -> PathBuf {
    std::env::var_os("OLLAMA_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".ollama/models"))
}

fn blob_path(models: &Path, digest: &str) -> PathBuf {
    models.join("blobs").join(digest.replace(':', "-"))
}

fn manifest_blobs(models: &Path, manifest: &Path) -> Vec<PathBuf> {
    let Some(m) = fs::read(manifest)
        .ok()
        .and_then(|b| serde_json::from_slice::<Manifest>(&b).ok())
    else {
        return Vec::new();
    };
    m.config
        .into_iter()
        .chain(m.layers)
        .filter(|l| !l.digest.is_empty())
        .map(|l| blob_path(models, &l.digest))
        .collect()
}

fn ollama_manifests(models: &Path) -> Vec<PathBuf> {
    WalkDir::new(models.join("manifests"))
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && !is_hidden(e.path()))
        .map(|e| e.into_path())
        .collect()
}

/// `registry.ollama.ai/library/llama3.1/8b` -> `llama3.1:8b`.
fn ollama_name(models: &Path, manifest: &Path) -> String {
    let rel = manifest
        .strip_prefix(models.join("manifests"))
        .unwrap_or(manifest);
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    match parts.as_slice() {
        [host, ns, model, tag] if host == "registry.ollama.ai" && ns == "library" => {
            format!("{model}:{tag}")
        }
        [host, ns, model, tag] if host == "registry.ollama.ai" => format!("{ns}/{model}:{tag}"),
        [host, ns, model, tag] => format!("{host}/{ns}/{model}:{tag}"),
        _ => rel.display().to_string(),
    }
}

fn ollama(home: &Path) -> Vec<Extra> {
    let models = ollama_dir(home);
    let manifests = ollama_manifests(&models);
    let uses: Vec<(PathBuf, Vec<PathBuf>)> = manifests
        .into_iter()
        .map(|m| {
            let b = manifest_blobs(&models, &m);
            (m, b)
        })
        .collect();
    let mut count: HashMap<&Path, usize> = HashMap::new();
    for (_, blobs) in &uses {
        for b in blobs {
            *count.entry(b.as_path()).or_default() += 1;
        }
    }
    uses.iter()
        .map(|(m, blobs)| {
            let own: u64 = blobs
                .iter()
                .filter(|b| count.get(b.as_path()) == Some(&1))
                .map(|b| size_of(b))
                .sum();
            let shared: u64 = blobs
                .iter()
                .filter(|b| count.get(b.as_path()).is_some_and(|n| *n > 1))
                .map(|b| size_of(b))
                .sum();
            let name = ollama_name(&models, m);
            let mut detail = pretty(&models, home);
            if shared > 0 {
                detail.push_str(&format!(
                    " · {} shared with other models stays",
                    crate::util::human_bytes(shared)
                ));
            }
            Extra {
                group: Group::Model,
                tool: "Ollama",
                name: name.clone(),
                detail,
                action: Action::Ollama {
                    name,
                    models: models.clone(),
                    manifest: m.clone(),
                },
                size: own,
                selected: false,
                auto: false,
                warn: Some("re-download needed".into()),
                modified: mtime(m),
                process: None,
                reveal: Some(m.clone()),
                history: false,
                twin: None,
            }
        })
        .collect()
}

/// Delete an Ollama model's files: the manifest, then every blob that no
/// remaining manifest uses.
pub fn ollama_remove_files(models: &Path, manifest: &Path) -> Result<()> {
    let blobs = manifest_blobs(models, manifest);
    fs::remove_file(manifest).with_context(|| format!("removing {}", manifest.display()))?;
    let still_used: HashSet<PathBuf> = ollama_manifests(models)
        .iter()
        .flat_map(|m| manifest_blobs(models, m))
        .collect();
    for b in blobs {
        if still_used.contains(&b) {
            continue;
        }
        match fs::remove_file(&b) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", b.display())),
        }
    }
    Ok(())
}

fn model_row(tool: &'static str, name: String, path: PathBuf, home: &Path) -> Extra {
    Extra {
        group: Group::Model,
        tool,
        name,
        detail: pretty(&path, home),
        size: size_of(&path),
        action: Action::Remove(vec![path.clone()]),
        selected: false,
        auto: false,
        warn: Some("re-download needed".into()),
        modified: newest_mtime(&path),
        process: None,
        reveal: Some(path),
        history: false,
        twin: None,
    }
}

fn hf_hub(home: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("HF_HUB_CACHE") {
        return PathBuf::from(p);
    }
    std::env::var_os("HF_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache/huggingface"))
        .join("hub")
}

fn model_folders(home: &Path) -> Vec<Extra> {
    let mut rows: Vec<(&'static str, String, PathBuf)> = Vec::new();
    // LM Studio: models/<publisher>/<model>
    for root in [".lmstudio/models", ".cache/lm-studio/models"] {
        for publisher in subdirs(&home.join(root)) {
            for m in subdirs(&publisher) {
                rows.push(("LM Studio", format!("{}/{}", name(&publisher), name(&m)), m));
            }
        }
    }
    // Hugging Face: hub/models--org--name, hub/datasets--org--name
    for d in subdirs(&hf_hub(home)) {
        let n = name(&d);
        let (prefix, rest) = match n.split_once("--") {
            Some(x) => x,
            None => continue,
        };
        let label = rest.replace("--", "/");
        let label = if prefix == "datasets" {
            format!("{label} (dataset)")
        } else if prefix == "models" {
            label
        } else {
            continue;
        };
        rows.push(("Hugging Face", label, d));
    }
    // Whisper / PyTorch hub
    for f in files(&home.join(".cache/whisper")) {
        rows.push(("Whisper", name(&f), f));
    }
    for d in subdirs(&home.join(".cache/torch/hub/checkpoints"))
        .into_iter()
        .chain(files(&home.join(".cache/torch/hub/checkpoints")))
    {
        rows.push(("PyTorch", name(&d), d));
    }
    // GPT4All: *.gguf files
    for root in [
        "Library/Application Support/nomic.ai/GPT4All",
        ".local/share/nomic.ai/GPT4All",
    ] {
        for f in files(&home.join(root)) {
            if f.extension().is_some_and(|e| e == "gguf" || e == "bin") {
                rows.push(("GPT4All", name(&f), f));
            }
        }
    }
    // Jan
    for root in [
        "jan/models",
        "Library/Application Support/Jan/data/models",
        "Library/Application Support/Jan/data/llamacpp/models",
        ".local/share/Jan/data/models",
        ".local/share/Jan/data/llamacpp/models",
    ] {
        for d in subdirs(&home.join(root)) {
            rows.push(("Jan", name(&d), d));
        }
    }
    rows.into_par_iter()
        .map(|(tool, n, p)| model_row(tool, n, p, home))
        .collect()
}

const MODEL_EXT: &[&str] = &["safetensors", "ckpt", "pt", "pth", "bin", "gguf", "onnx"];

/// ComfyUI and Stable Diffusion web UI installs under the scan folders.
fn image_apps(roots: &[PathBuf]) -> Vec<(&'static str, PathBuf)> {
    let mut found = Vec::new();
    for root in roots {
        let mut it = WalkDir::new(root)
            .max_depth(4)
            .follow_links(false)
            .into_iter();
        while let Some(Ok(e)) = it.next() {
            if !e.file_type().is_dir() {
                continue;
            }
            let p = e.path();
            let n = e.file_name().to_string_lossy();
            if e.depth() > 0 && (n.starts_with('.') || is_artifact_name(&n)) {
                it.skip_current_dir();
                continue;
            }
            let app = if p.join("comfy").is_dir() && p.join("main.py").is_file() {
                Some("ComfyUI")
            } else if p.join("webui.py").is_file() && p.join("modules").is_dir() {
                Some("Stable Diffusion web UI")
            } else {
                None
            };
            if let Some(app) = app {
                found.push((app, p.to_path_buf()));
                it.skip_current_dir();
            }
        }
    }
    found
}

fn image_models(roots: &[PathBuf]) -> Vec<Extra> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut rows = Vec::new();
    for (app, dir) in image_apps(roots) {
        for f in WalkDir::new(dir.join("models"))
            .max_depth(3)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let p = f.path();
            if f.file_type().is_file()
                && p.extension()
                    .is_some_and(|e| MODEL_EXT.contains(&e.to_string_lossy().as_ref()))
            {
                let kind = p.parent().map(name).unwrap_or_default();
                let mut row = model_row(app, name(p), p.to_path_buf(), &home);
                row.detail = format!("{kind} · {}", row.detail);
                rows.push(row);
            }
        }
    }
    rows
}

// ───────────────────────────── AI coding tools ─────────────────────────────

fn app_support(home: &Path, app: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support").join(app)
    } else {
        home.join(".config").join(app)
    }
}

fn cache_row(
    tool: &'static str,
    name: &str,
    dirs: Vec<PathBuf>,
    process: Option<&'static str>,
    home: &Path,
) -> Option<Extra> {
    let dirs: Vec<PathBuf> = dirs.into_iter().filter(|d| d.is_dir()).collect();
    if dirs.is_empty() {
        return None;
    }
    Some(Extra {
        group: Group::Tool,
        tool,
        name: name.into(),
        detail: dirs
            .iter()
            .map(|d| pretty(d, home))
            .collect::<Vec<_>>()
            .join(", "),
        size: dirs.iter().map(|d| dir_size(d)).sum(),
        reveal: dirs.first().cloned(),
        action: Action::Contents(dirs),
        selected: true,
        auto: true,
        warn: None,
        modified: None,
        process,
        history: false,
        twin: None,
    })
}

/// Electron apps keep their throwaway caches in the same few folders.
const ELECTRON_CACHES: &[&str] = &["Cache", "CachedData", "Code Cache", "GPUCache"];

fn electron(home: &Path, tool: &'static str, app: &str, process: &'static str) -> Option<Extra> {
    let base = app_support(home, app);
    cache_row(
        tool,
        "Cache",
        ELECTRON_CACHES.iter().map(|c| base.join(c)).collect(),
        Some(process),
        home,
    )
}

/// Claude Code keeps every update in `versions/`; only the newest and the one
/// `claude` points to are needed.
pub fn claude_old_versions(home: &Path) -> Vec<PathBuf> {
    let dir = home.join(".local/share/claude/versions");
    let all: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| !is_hidden(p))
        .collect();
    let in_use = fs::canonicalize(home.join(".local/bin/claude")).ok();
    let mut old = older_versions(all);
    old.retain(|p| fs::canonicalize(p).ok() != in_use);
    old
}

fn tool_caches(home: &Path) -> Vec<Extra> {
    let mut out = Vec::new();
    let old = claude_old_versions(home);
    if !old.is_empty() {
        out.push(Extra {
            group: Group::Tool,
            tool: "Claude Code",
            name: format!("Old versions ({})", old.len()),
            detail: "Keeps the newest and the one in use".into(),
            size: old.iter().map(|p| size_of(p)).sum(),
            reveal: old.first().cloned(),
            action: Action::Remove(old),
            selected: true,
            auto: true,
            warn: None,
            modified: None,
            process: None,
            history: false,
            twin: None,
        });
    }
    out.extend(electron(home, "Claude", "Claude", "Claude"));
    let vm = app_support(home, "Claude").join("vm_bundles");
    if vm.is_dir() {
        out.push(Extra {
            group: Group::Tool,
            tool: "Claude",
            name: "Virtual machine image".into(),
            detail: pretty(&vm, home),
            size: dir_size(&vm),
            reveal: Some(vm.clone()),
            action: Action::Remove(vec![vm]),
            selected: false,
            auto: false,
            warn: Some("re-download needed".into()),
            modified: None,
            process: Some("Claude"),
            history: false,
            twin: None,
        });
    }
    out.extend(cache_row(
        "opencode",
        "Packages and tools",
        vec![
            home.join(".cache/opencode/packages"),
            home.join(".cache/opencode/bin"),
        ],
        Some("opencode"),
        home,
    ));
    out.extend(cache_row(
        "Codex",
        "Cache",
        vec![home.join(".codex/.tmp"), home.join(".codex/cache")],
        Some("codex"),
        home,
    ));
    out.extend(cache_row(
        "Gemini",
        "Temporary files",
        vec![home.join(".gemini/tmp")],
        None,
        home,
    ));
    let profile = home.join(".gemini/antigravity-browser-profile");
    out.extend(cache_row(
        "Antigravity",
        "Browser cache",
        [
            "Default/Cache",
            "Default/Code Cache",
            "Default/GPUCache",
            "ShaderCache",
            "GrShaderCache",
        ]
        .iter()
        .map(|d| profile.join(d))
        .collect(),
        Some("Antigravity"),
        home,
    ));
    out.extend(electron(home, "Antigravity", "Antigravity", "Antigravity"));
    out.extend(electron(home, "Cursor", "Cursor", "Cursor"));
    out.extend(electron(home, "Windsurf", "Windsurf", "Windsurf"));
    out
}

fn older_than(p: &Path, cutoff: SystemTime) -> bool {
    mtime(p).is_some_and(|t| t < cutoff)
}

/// Old chat history: session logs untouched for `days`. Settings, memory,
/// skills and plugins are never included.
pub fn history_files(home: &Path, days: u32) -> Vec<(&'static str, &'static str, Vec<PathBuf>)> {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(days as u64 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut out = Vec::new();

    // Claude Code: projects/<project>/<session>.jsonl plus its <session>/ folder.
    let mut claude = Vec::new();
    for project in subdirs(&home.join(".claude/projects")) {
        for f in files(&project) {
            if f.extension().is_some_and(|e| e == "jsonl") && older_than(&f, cutoff) {
                let folder = f.with_extension("");
                if folder.is_dir()
                    && name(&folder) != "memory"
                    && newest_mtime(&folder).is_none_or(|t| t < cutoff)
                {
                    claude.push(folder);
                }
                claude.push(f);
            }
        }
    }
    for sub in ["transcripts", "file-history"] {
        for p in fs::read_dir(home.join(".claude").join(sub))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            if !is_hidden(&p) && newest_mtime(&p).is_some_and(|t| t < cutoff) {
                claude.push(p);
            }
        }
    }
    out.push(("Claude Code", "claude", claude));

    // Codex: sessions/YYYY/MM/DD/*.jsonl and archived_sessions/*.jsonl
    let codex: Vec<PathBuf> = ["sessions", "archived_sessions"]
        .iter()
        .flat_map(|d| {
            WalkDir::new(home.join(".codex").join(d))
                .follow_links(false)
                .into_iter()
                .flatten()
                .filter(|e| e.file_type().is_file())
                .map(|e| e.into_path())
                .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                .filter(|p| older_than(p, cutoff))
                .collect::<Vec<_>>()
        })
        .collect();
    out.push(("Codex", "codex", codex));

    // opencode keeps per-session side files (diffs, tool output) next to its
    // database. Only those old files are offered; the sessions stay.
    let oc = home.join(".local/share/opencode");
    let mut opencode: Vec<PathBuf> = ["session_diff", "agent-usage-reminder", "directory-readme"]
        .iter()
        .flat_map(|d| files(&oc.join("storage").join(d)))
        .filter(|p| name(p).starts_with("ses_"))
        .collect();
    opencode.extend(files(&oc.join("tool-output")));
    opencode.retain(|p| older_than(p, cutoff));
    out.push(("opencode", "opencode", opencode));
    out
}

fn history(home: &Path, days: u32) -> Vec<Extra> {
    history_files(home, days)
        .into_iter()
        .filter(|(_, _, files)| !files.is_empty())
        .map(|(tool, process, files)| Extra {
            group: Group::Tool,
            tool,
            name: format!("Chat history older than {days} days"),
            detail: format!("{} session file(s)", files.len()),
            size: files.iter().map(|p| size_of(p)).sum(),
            reveal: files
                .first()
                .and_then(|p| p.parent().map(Path::to_path_buf)),
            action: Action::Remove(files),
            selected: false,
            auto: false,
            warn: Some("your chat history".into()),
            modified: None,
            process: Some(process),
            history: true,
            twin: None,
        })
        .collect()
}

// ───────────────────────────── Xcode & Android ─────────────────────────────

/// Debug symbols Xcode copies for every OS version of a connected device:
/// keep the newest per platform, offer the rest.
fn device_support(home: &Path) -> Vec<Extra> {
    let xcode = home.join("Library/Developer/Xcode");
    let mut out = Vec::new();
    for platform in ["iOS", "watchOS", "tvOS", "visionOS", "macOS"] {
        let dir = xcode.join(format!("{platform} DeviceSupport"));
        for p in older_versions(subdirs(&dir)) {
            let mut r = dev_row(
                "Xcode device support",
                format!("{platform} {}", name(&p)),
                vec![p],
                home,
            );
            r.warn = None;
            out.push(r);
        }
    }
    out
}

pub fn android_sdk(home: &Path) -> Option<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .chain([home.join("Library/Android/sdk"), home.join("Android/Sdk")])
        .find(|p| p.is_dir())
}

fn avd_home(home: &Path) -> PathBuf {
    std::env::var_os("ANDROID_AVD_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".android/avd"))
}

fn dev_row(tool: &'static str, name: String, paths: Vec<PathBuf>, home: &Path) -> Extra {
    Extra {
        group: Group::Dev,
        tool,
        name,
        detail: paths.first().map(|p| pretty(p, home)).unwrap_or_default(),
        size: paths.iter().map(|p| size_of(p)).sum(),
        reveal: paths.first().cloned(),
        modified: paths.first().and_then(|p| newest_mtime(p)),
        action: Action::Remove(paths),
        selected: true,
        auto: true,
        warn: None,
        process: None,
        history: false,
        twin: None,
    }
}

/// System images an emulator uses, as `system-images/android-36/google_apis/arm64-v8a`.
fn images_in_use(avds: &[PathBuf]) -> HashSet<String> {
    avds.iter()
        .filter_map(|a| fs::read_to_string(a.join("config.ini")).ok())
        .flat_map(|cfg| {
            cfg.lines()
                .filter_map(|l| {
                    let (k, v) = l.split_once('=')?;
                    k.trim()
                        .starts_with("image.sysdir")
                        .then(|| v.trim().trim_end_matches('/').replace('\\', "/"))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn android(home: &Path) -> Vec<Extra> {
    let mut out = Vec::new();
    let avds: Vec<PathBuf> = subdirs(&avd_home(home))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "avd"))
        .collect();
    if let Some(sdk) = android_sdk(home) {
        for (dir, label) in [
            ("build-tools", "Build tools"),
            ("ndk", "NDK"),
            ("platforms", "Platform"),
        ] {
            for p in older_versions(subdirs(&sdk.join(dir))) {
                out.push(dev_row(
                    "Android SDK",
                    format!("{label} {} (older)", name(&p)),
                    vec![p],
                    home,
                ));
            }
        }
        let used = images_in_use(&avds);
        for api in subdirs(&sdk.join("system-images")) {
            for tag in subdirs(&api) {
                for abi in subdirs(&tag) {
                    let id = format!("system-images/{}/{}/{}", name(&api), name(&tag), name(&abi));
                    let in_use = used.contains(&id);
                    let mut row = dev_row(
                        "Android SDK",
                        format!("System image {} {} {}", name(&api), name(&tag), name(&abi)),
                        vec![abi.clone()],
                        home,
                    );
                    row.selected = !in_use;
                    row.auto = false;
                    if in_use {
                        row.warn = Some("an emulator uses it".into());
                    }
                    out.push(row);
                }
            }
        }
    }
    for avd in avds {
        let ini = avd.with_extension("ini");
        let mut paths = vec![avd.clone()];
        if ini.is_file() {
            paths.push(ini);
        }
        let stem = avd
            .file_stem()
            .map(|s| s.to_string_lossy().replace('_', " "))
            .unwrap_or_default();
        let mut row = dev_row("Android emulator", stem, paths, home);
        row.selected = false;
        row.auto = false;
        row.warn = Some("deletes the emulator".into());
        out.push(row);
    }
    out
}

fn gradle(home: &Path) -> Vec<Extra> {
    let dists = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".gradle"))
        .join("wrapper/dists");
    older_versions(subdirs(&dists))
        .into_iter()
        .map(|p| dev_row("Gradle", format!("{} (older)", name(&p)), vec![p], home))
        .collect()
}

/// Read a property list with the system `plutil` (not an Xcode tool).
pub(crate) fn read_plist(p: &Path) -> Option<serde_json::Value> {
    let out = Command::new("plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(p)
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// Simulator runtimes installed on this Mac, e.g. `com.apple.CoreSimulator.SimRuntime.iOS-17-5`.
fn installed_runtimes() -> HashSet<String> {
    let mut dirs: Vec<PathBuf> = vec![PathBuf::from(
        "/Library/Developer/CoreSimulator/Profiles/Runtimes",
    )];
    for vol in subdirs(Path::new("/Library/Developer/CoreSimulator/Volumes")) {
        dirs.push(vol.join("Library/Developer/CoreSimulator/Profiles/Runtimes"));
    }
    for app in fs::read_dir("/Applications")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
    {
        let n = app.file_name().to_string_lossy().into_owned();
        if n.starts_with("Xcode") && n.ends_with(".app") {
            for platform in subdirs(&app.path().join("Contents/Developer/Platforms")) {
                dirs.push(platform.join("Library/Developer/CoreSimulator/Profiles/Runtimes"));
            }
        }
    }
    dirs.iter()
        .flat_map(|d| subdirs(d))
        .filter(|r| r.extension().is_some_and(|e| e == "simruntime"))
        .filter_map(|r| {
            read_plist(&r.join("Contents/Info.plist"))?
                .get("CFBundleIdentifier")?
                .as_str()
                .map(String::from)
        })
        .collect()
}

fn simulators(home: &Path) -> Vec<Extra> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let devices = home.join("Library/Developer/CoreSimulator/Devices");
    let all = subdirs(&devices);
    if all.is_empty() {
        return Vec::new();
    }
    let runtimes = installed_runtimes();
    // Without a list of runtimes we can't tell what's unavailable; don't guess.
    if runtimes.is_empty() {
        return Vec::new();
    }
    let gone: Vec<PathBuf> = all
        .into_iter()
        .filter(|d| {
            read_plist(&d.join("device.plist"))
                .and_then(|v| v.get("runtime")?.as_str().map(String::from))
                .is_some_and(|rt| !runtimes.contains(&rt))
        })
        .collect();
    if gone.is_empty() {
        return Vec::new();
    }
    vec![Extra {
        group: Group::Dev,
        tool: "Xcode",
        name: format!(
            "Simulators for iOS versions you no longer have ({})",
            gone.len()
        ),
        detail: pretty(&devices, home),
        size: gone.iter().map(|d| dir_size(d)).sum(),
        reveal: Some(devices),
        action: Action::Simctl(vec!["delete".into(), "unavailable".into()]),
        selected: true,
        auto: false,
        warn: None,
        modified: None,
        process: None,
        history: false,
        twin: None,
    }]
}

/// Xcode's first-launch setup is done, so `xcrun simctl` won't ask to install anything.
fn xcode_ready() -> bool {
    Command::new("xcodebuild")
        .arg("-checkFirstLaunchStatus")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

// ───────────────────────────── delete ─────────────────────────────

/// How an extra was removed.
pub enum Removed {
    Freed,
    Trashed,
}

pub fn delete(e: &Extra, trash: bool, moved: &mut Vec<Trashed>) -> Result<Removed> {
    if let Some(p) = e.process {
        if Running::now().has(p) {
            bail!("{} {}: close {} first", e.tool, e.name, e.tool);
        }
    }
    match &e.action {
        Action::Remove(paths) => {
            if trash {
                trashcan::move_to_trash(paths, moved)?;
                return Ok(Removed::Trashed);
            }
            for p in paths {
                let res = if p.is_dir() && !p.is_symlink() {
                    fs::remove_dir_all(p)
                } else {
                    fs::remove_file(p)
                };
                match res {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err).with_context(|| p.display().to_string()),
                }
            }
            Ok(Removed::Freed)
        }
        Action::Trash(paths) => {
            trashcan::move_to_trash(paths, moved)?;
            Ok(Removed::Trashed)
        }
        Action::Contents(dirs) => {
            for d in dirs {
                if trash {
                    trashcan::trash_contents(d, moved)?;
                } else {
                    clear_dir_contents(d).with_context(|| d.display().to_string())?;
                }
            }
            Ok(if trash {
                Removed::Trashed
            } else {
                Removed::Freed
            })
        }
        Action::Ollama {
            name,
            models,
            manifest,
        } => {
            if has_command("ollama") {
                let ok = Command::new("ollama")
                    .args(["rm", name])
                    .output()
                    .is_ok_and(|o| o.status.success());
                if ok {
                    return Ok(Removed::Freed);
                }
            }
            // Ollama isn't installed or its server isn't running.
            ollama_remove_files(models, manifest)?;
            Ok(Removed::Freed)
        }
        Action::Simctl(args) => {
            if !xcode_ready() {
                bail!(
                    "{}: open Xcode once to finish its setup, then try again",
                    e.name
                );
            }
            let out = Command::new("xcrun").arg("simctl").args(args).output()?;
            if !out.status.success() {
                bail!(
                    "{}: {}",
                    e.name,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(Removed::Freed)
        }
        Action::Command { program, args, cwd } => {
            let mut c = Command::new(program);
            c.args(args);
            if let Some(d) = cwd {
                c.current_dir(d);
            }
            let out = c.output().with_context(|| program.clone())?;
            if !out.status.success() {
                bail!(
                    "{}: {}",
                    e.name,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(Removed::Freed)
        }
        Action::Report(cmd) => bail!(
            "{}: diskdiet doesn't remove this; run `{cmd}` yourself",
            e.name
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("diskdiet-extras-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(p: &Path, bytes: usize) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![7u8; bytes]).unwrap();
    }

    fn manifest(models: &Path, model: &str, tag: &str, blobs: &[&str]) -> PathBuf {
        let p = models
            .join("manifests/registry.ollama.ai/library")
            .join(model)
            .join(tag);
        let layers: Vec<String> = blobs
            .iter()
            .map(|b| format!(r#"{{"digest":"sha256:{b}","size":1}}"#))
            .collect();
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            format!(
                r#"{{"config":{{"digest":"sha256:cfg{model}"}},"layers":[{}]}}"#,
                layers.join(",")
            ),
        )
        .unwrap();
        for b in blobs {
            write(&models.join(format!("blobs/sha256-{b}")), 8192);
        }
        write(&models.join(format!("blobs/sha256-cfg{model}")), 10);
        p
    }

    #[test]
    fn ollama_keeps_shared_blobs() {
        let home = tmp("ollama");
        let models = home.join(".ollama/models");
        let a = manifest(&models, "llama3.1", "8b", &["shared", "onlya"]);
        manifest(&models, "mistral", "7b", &["shared", "onlyb"]);
        std::env::remove_var("OLLAMA_MODELS");
        let rows = ollama(&home);
        assert_eq!(rows.len(), 2);
        let llama = rows.iter().find(|r| r.name == "llama3.1:8b").unwrap();
        assert!(!llama.selected && !llama.auto);
        assert!(llama.detail.contains("shared with other models"));
        ollama_remove_files(&models, &a).unwrap();
        assert!(!a.exists());
        assert!(!models.join("blobs/sha256-onlya").exists());
        assert!(
            models.join("blobs/sha256-shared").exists(),
            "shared blob must stay"
        );
        assert!(models.join("blobs/sha256-onlyb").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn hugging_face_rows() {
        let home = tmp("hf");
        std::env::remove_var("HF_HOME");
        std::env::remove_var("HF_HUB_CACHE");
        write(
            &home.join(".cache/huggingface/hub/models--Systran--faster-whisper-small/blobs/x"),
            5000,
        );
        write(
            &home.join(".cache/huggingface/hub/datasets--org--set/blobs/y"),
            5000,
        );
        let rows = model_folders(&home);
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"Systran/faster-whisper-small"));
        assert!(names.contains(&"org/set (dataset)"));
        assert!(rows.iter().all(|r| !r.selected && !r.auto));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn claude_keeps_newest_and_current() {
        let home = tmp("claude");
        let v = home.join(".local/share/claude/versions");
        for n in ["2.1.9", "2.1.10", "2.1.11"] {
            write(&v.join(n), 100);
        }
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(v.join("2.1.9"), home.join(".local/bin/claude")).unwrap();
        let old = claude_old_versions(&home);
        let names: Vec<_> = old.iter().map(|p| name(p)).collect();
        #[cfg(unix)]
        assert_eq!(names, vec!["2.1.10"]);
        fs::remove_dir_all(home).unwrap();
    }

    fn age(p: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 86_400);
        let f = fs::File::options()
            .write(true)
            .open(p)
            .or_else(|_| fs::File::open(p))
            .unwrap();
        f.set_modified(t).unwrap();
    }

    #[test]
    fn history_skips_memory_settings_and_recent() {
        let home = tmp("history");
        let proj = home.join(".claude/projects/-code-app");
        let old = proj.join("old.jsonl");
        let new = proj.join("new.jsonl");
        write(&old, 10);
        write(&new, 10);
        write(&proj.join("memory/MEMORY.md"), 10);
        write(&home.join(".claude/settings.json"), 10);
        write(&home.join(".claude/CLAUDE.md"), 10);
        age(&old, 90);
        age(&proj.join("memory/MEMORY.md"), 90);
        let codex_old = home.join(".codex/sessions/2025/01/02/rollout-a.jsonl");
        write(&codex_old, 10);
        age(&codex_old, 90);
        write(&home.join(".codex/auth.json"), 10);
        let found = history_files(&home, 30);
        let all: Vec<&PathBuf> = found.iter().flat_map(|(_, _, f)| f).collect();
        assert!(all.contains(&&old));
        assert!(all.contains(&&codex_old));
        assert!(!all.contains(&&new));
        assert!(all.iter().all(|p| !p.to_string_lossy().contains("memory")));
        assert!(all
            .iter()
            .all(|p| !p.ends_with("settings.json") && !p.ends_with("auth.json")));
        let rows = history(&home, 30);
        assert!(rows.iter().all(|r| !r.selected && !r.auto && r.history));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn android_and_gradle_keep_newest() {
        let home = tmp("android");
        let sdk = home.join("Library/Android/sdk");
        std::env::remove_var("ANDROID_HOME");
        std::env::remove_var("ANDROID_SDK_ROOT");
        std::env::remove_var("ANDROID_AVD_HOME");
        std::env::remove_var("GRADLE_USER_HOME");
        for d in [
            "build-tools/34.0.0",
            "build-tools/36.0.0",
            "build-tools/9.0.0",
            "platforms/android-34",
            "platforms/android-36",
        ] {
            write(&sdk.join(d).join("f"), 100);
        }
        write(
            &sdk.join("system-images/android-36/google_apis/arm64-v8a/f"),
            100,
        );
        write(
            &sdk.join("system-images/android-33/google_apis/arm64-v8a/f"),
            100,
        );
        let avd = home.join(".android/avd/Pixel.avd");
        write(&avd.join("config.ini"), 0);
        fs::write(
            avd.join("config.ini"),
            "image.sysdir.1=system-images/android-36/google_apis/arm64-v8a/\n",
        )
        .unwrap();
        write(&home.join(".android/avd/Pixel.ini"), 10);
        for g in ["gradle-8.9-bin", "gradle-8.12-all"] {
            write(&home.join(".gradle/wrapper/dists").join(g).join("f"), 100);
        }
        let rows: Vec<Extra> = android(&home).into_iter().chain(gradle(&home)).collect();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"Build tools 34.0.0 (older)"));
        assert!(names.contains(&"Build tools 9.0.0 (older)"));
        assert!(!names.iter().any(|n| n.contains("36.0.0")));
        assert!(names.contains(&"Platform android-34 (older)"));
        assert!(!names.iter().any(|n| n.contains("android-36 (older)")));
        assert!(names.contains(&"gradle-8.9-bin (older)"));
        assert!(!names.iter().any(|n| n.contains("8.12")));
        let used = rows
            .iter()
            .find(|r| r.name.contains("android-36 google_apis"))
            .unwrap();
        let unused = rows
            .iter()
            .find(|r| r.name.contains("android-33 google_apis"))
            .unwrap();
        assert!(!used.selected && unused.selected);
        let emu = rows.iter().find(|r| r.tool == "Android emulator").unwrap();
        assert!(!emu.selected && !emu.auto);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn ps_ignores_background_helpers() {
        let ps = "/Users/u/.local/bin/claude --chrome-native-host\n/Applications/Cursor.app/Contents/MacOS/Cursor\n/opt/bin/codex exec\n";
        let s = parse_ps(ps);
        assert!(!s.contains("claude"));
        assert!(s.contains("Cursor") && s.contains("codex"));
    }

    #[test]
    fn versions() {
        assert!(version_key("gradle-8.9-bin") < version_key("gradle-8.12-all"));
        assert!(version_key("android-9") < version_key("android-34"));
        assert!(version_key("27.0.12077973") < version_key("28.2.13676358"));
    }
}
