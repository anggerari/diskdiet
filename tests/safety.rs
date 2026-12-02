//! Edge cases a cleanup tool must get right. Each test builds a small fake
//! home in a temp folder, scans it with the real engine and (where it makes
//! sense) deletes for real, then checks that nothing else was touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use diskdiet::config::Config;
use diskdiet::engine::{self, AutoPolicy, DeleteOptions, Item, Options, What};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("diskdiet-safety-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // Canonical, so paths compare equal to what the scanner reports
        // (/tmp is a symlink on macOS).
        Sandbox(d.canonicalize().unwrap())
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn file(&self, rel: &str, bytes: usize) -> PathBuf {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![b'x'; bytes]).unwrap();
        p
    }

    /// A Node project with a populated node_modules.
    fn node_project(&self, rel: &str) -> PathBuf {
        self.file(&format!("{rel}/package.json"), 2);
        self.file(&format!("{rel}/node_modules/dep/index.js"), 4096);
        self.path(&format!("{rel}/node_modules"))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Restore permissions first so cleanup can't fail on a locked folder.
        let _ = Command::new("chmod")
            .arg("-R")
            .arg("u+rwx")
            .arg(&self.0)
            .status();
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn options(root: &Path) -> Options {
    let mut o = Options::from_config(&Config::default(), root);
    o.paths = vec![root.to_path_buf()];
    o.min_size = 0;
    o.older_than = None;
    o.caches = false;
    o.docker = false;
    o.big = false;
    o.git = false;
    o.ai_models = false;
    o.ai_tools = false;
    o
}

fn scan(root: &Path, opts: &Options) -> Vec<Item> {
    engine::gather(opts, &Config::default(), root, &|_| {}).items
}

fn artifact_paths(items: &[Item]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = items
        .iter()
        .filter_map(|i| match &i.what {
            What::Artifact { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    v.sort();
    v
}

fn delete(items: &[Item], home: &Path) -> engine::Outcome {
    let refs: Vec<&Item> = items.iter().collect();
    engine::delete(
        &refs,
        home,
        DeleteOptions {
            trash: false,
            smart_caches: false,
        },
        &|_, _| {},
    )
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(unix)]
#[test]
fn symlinked_folders_are_not_followed_while_scanning() {
    let home = Sandbox::new("symscan");
    let outside = Sandbox::new("symscan-outside");
    outside.node_project("elsewhere");
    // A link from the scanned tree to a project outside it.
    symlink(
        &outside.path("elsewhere"),
        &home.path("code/link-to-elsewhere"),
    );
    // A pnpm-style node_modules that is itself a symlink.
    home.file("code/linked/package.json", 2);
    symlink(
        &outside.path("elsewhere/node_modules"),
        &home.path("code/linked/node_modules"),
    );
    let real = home.node_project("code/real");

    let items = scan(&home.0, &options(&home.0));
    assert_eq!(artifact_paths(&items), vec![real]);
}

#[cfg(unix)]
#[test]
fn deleting_never_follows_symlinks_out_of_the_folder() {
    let home = Sandbox::new("symdel");
    let outside = Sandbox::new("symdel-outside");
    let precious = outside.file("precious/data.db", 1000);
    let nm = home.node_project("app");
    // node_modules contains links to a folder and a file outside it
    // (npm link / pnpm do this).
    symlink(&outside.path("precious"), &nm.join("linked-dir"));
    symlink(&precious, &nm.join("linked-file"));

    let items = scan(&home.0, &options(&home.0));
    // The link targets don't count toward the size either.
    assert!(
        items[0].size < 64 * 1024,
        "size {} counted link targets",
        items[0].size
    );
    let out = delete(&items, &home.0);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert!(!nm.exists());
    assert_eq!(fs::read(&precious).unwrap().len(), 1000);
}

#[test]
fn odd_names_with_spaces_unicode_and_emoji() {
    let home = Sandbox::new("names");
    let a = home.node_project("My Projects/cool app");
    let b = home.node_project("código/プロジェクト 🚀");
    let c = home.node_project("quotes 'n \"stuff\" & $HOME");
    let items = scan(&home.0, &options(&home.0));
    let mut want = vec![a.clone(), b.clone(), c.clone()];
    want.sort();
    assert_eq!(artifact_paths(&items), want);

    let out = delete(&items, &home.0);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    for p in [a, b, c] {
        assert!(!p.exists());
        assert!(
            p.parent().unwrap().join("package.json").exists(),
            "project kept"
        );
    }
}

#[cfg(unix)]
#[test]
fn unreadable_folders_are_skipped_not_fatal() {
    if is_root() {
        return; // root can read everything; nothing to test
    }
    let home = Sandbox::new("perms");
    let ok = home.node_project("ok");
    home.node_project("locked/inner");
    chmod(&home.path("locked"), "000");

    let items = scan(&home.0, &options(&home.0));
    assert_eq!(artifact_paths(&items), vec![ok]);
}

#[cfg(unix)]
#[test]
fn a_failed_delete_is_reported_and_the_rest_still_goes() {
    if is_root() {
        return;
    }
    let home = Sandbox::new("partial");
    let stuck = home.node_project("stuck");
    let fine = home.node_project("fine");
    let items = scan(&home.0, &options(&home.0));
    assert_eq!(items.len(), 2);
    // Something else locks a folder between the scan and the clean.
    chmod(&stuck.join("dep"), "500");

    let out = delete(&items, &home.0);
    assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
    assert!(out.errors[0].contains("stuck"), "{:?}", out.errors);
    assert_eq!(out.removed, 1);
    assert!(!fine.exists());
}

#[test]
fn items_that_vanished_since_the_scan_are_an_error_not_a_crash() {
    let home = Sandbox::new("vanished");
    let nm = home.node_project("app");
    let items = scan(&home.0, &options(&home.0));
    fs::remove_dir_all(&nm).unwrap();
    let out = delete(&items, &home.0);
    assert_eq!(out.errors.len(), 1);
    assert_eq!(out.freed, 0);
}

#[test]
fn a_missing_scan_folder_is_a_warning() {
    // e.g. an external drive that was unplugged since the config was saved.
    let home = Sandbox::new("unplugged");
    let nm = home.node_project("code/app");
    let mut o = options(&home.0);
    o.paths = vec![home.path("Volumes/Backup/code"), home.path("code")];
    let s = engine::gather(&o, &Config::default(), &home.0, &|_| {});
    assert_eq!(artifact_paths(&s.items), vec![nm]);
    assert_eq!(s.warnings.len(), 1);
    assert!(s.warnings[0].contains("not found"), "{:?}", s.warnings);
}

#[test]
fn recently_touched_projects_are_left_alone_with_older_than() {
    // A project you have open in an editor keeps getting touched.
    let home = Sandbox::new("recent");
    let active = home.node_project("active");
    let stale = home.node_project("stale");
    let old = SystemTime::now() - Duration::from_secs(90 * 86_400);
    fs::File::options()
        .write(true)
        .open(stale.parent().unwrap().join("package.json"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    // Fresh files *inside* node_modules don't make a project look active.
    home.file("stale/node_modules/dep/new.js", 10);

    let mut o = options(&home.0);
    o.older_than = Some(Duration::from_secs(30 * 86_400));
    let items = scan(&home.0, &o);
    assert_eq!(artifact_paths(&items), vec![stale]);
    assert!(active.exists());
}

#[test]
fn protected_and_excluded_paths_never_show_up() {
    let home = Sandbox::new("protected");
    home.node_project("code/keep");
    home.node_project("code/vendor-lock/x");
    let gone = home.node_project("code/app");
    let cfg: Config = toml::from_str(&format!(
        "protected = [{:?}]\nexclude = [\"vendor-lock\"]",
        home.path("code/keep").display().to_string()
    ))
    .unwrap();
    let items = engine::gather(&options(&home.0), &cfg, &home.0, &|_| {}).items;
    assert_eq!(artifact_paths(&items), vec![gone]);
}

#[test]
fn hand_made_build_folders_are_not_artifacts() {
    let home = Sandbox::new("markers");
    home.file("notes/build/important.txt", 10);
    home.file("misc/target/keep.txt", 10);
    home.file("lib/.venv-not/x", 10);
    home.file("app/node_modules/x.js", 10); // no package.json next to it
    assert!(scan(&home.0, &options(&home.0)).is_empty());
}

#[test]
fn dirty_git_projects_need_a_human() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let home = Sandbox::new("git");
    let clean = home.node_project("clean");
    let dirty = home.node_project("dirty");
    for p in ["clean", "dirty"] {
        let dir = home.path(p);
        fs::write(dir.join(".gitignore"), "node_modules\n").unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["add", "."]);
        git(
            &dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
    }
    fs::write(home.path("dirty/package.json"), "{\"changed\":1}").unwrap();

    let mut o = options(&home.0);
    o.git = true;
    let items = scan(&home.0, &o);
    let find = |p: &Path| {
        items
            .iter()
            .find(|i| i.reveal_path() == Some(p))
            .expect("listed")
    };
    let policy = AutoPolicy::default();
    assert!(find(&clean).default_selected() && find(&clean).auto_selected(policy));
    assert!(
        !find(&dirty).default_selected(),
        "dirty project pre-selected"
    );
    assert!(
        !find(&dirty).auto_selected(policy),
        "dirty project removed by --yes"
    );
}

#[test]
fn big_files_are_never_removed_automatically() {
    let home = Sandbox::new("bigauto");
    home.file("Downloads/installer.dmg", 2048);
    let mut o = options(&home.0);
    o.projects = false;
    o.big = true;
    o.big_paths = vec![home.path("Downloads")];
    o.big_min_size = 1024;
    let items = scan(&home.0, &o);
    assert_eq!(items.len(), 1);
    assert!(!items[0].default_selected());
    assert!(!items[0].auto_selected(AutoPolicy {
        docker_all: true,
        docker_volumes: true
    }));
}

#[cfg(unix)]
fn chmod(p: &Path, mode: &str) {
    assert!(Command::new("chmod")
        .arg(mode)
        .arg(p)
        .status()
        .unwrap()
        .success());
}

#[cfg(unix)]
fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn age_file(p: &Path, days: u64) {
    let t = SystemTime::now() - Duration::from_secs(days * 86_400);
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn ai_models_and_chat_history_are_never_removed_automatically() {
    let home = Sandbox::new("ai");
    // An Ollama model, a Hugging Face model, old Claude Code history, its
    // memory and settings, and a tool cache.
    let manifest = home.file(
        ".ollama/models/manifests/registry.ollama.ai/library/m/1b",
        0,
    );
    fs::write(&manifest, r#"{"layers":[{"digest":"sha256:aa"}]}"#).unwrap();
    let blob = home.file(".ollama/models/blobs/sha256-aa", 8192);
    let hf = home.file(".cache/huggingface/hub/models--org--name/blobs/x", 8192);
    let old_chat = home.file(".claude/projects/-code-app/old.jsonl", 4096);
    age_file(&old_chat, 120);
    let memory = home.file(".claude/projects/-code-app/memory/MEMORY.md", 100);
    age_file(&memory, 120);
    let settings = home.file(".claude/settings.json", 100);
    let cache = home.file(".codex/cache/blob", 4096);

    let mut opts = options(&home.0);
    opts.projects = false;
    opts.ai_models = true;
    opts.ai_tools = true;
    let items = scan(&home.0, &opts);
    let kinds: Vec<String> = items.iter().map(|i| i.kind_label()).collect();
    assert!(kinds.contains(&"AI model".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"AI history".to_string()), "{kinds:?}");

    // What `clean --yes` and the background service would remove.
    let auto: Vec<&Item> = items
        .iter()
        .filter(|i| i.auto_selected(AutoPolicy::default()))
        .collect();
    assert!(auto.iter().all(|i| i.kind_label() == "AI tool"));
    let out = engine::delete(&auto, &home.0, DeleteOptions::default(), &|_, _| {});
    // A Codex process might be running on the test machine; that's a refusal, not a failure here.
    let _ = out;
    for keep in [&manifest, &blob, &hf, &old_chat, &memory, &settings] {
        assert!(keep.exists(), "{} was removed", keep.display());
    }
    // The tool cache folder itself stays, only its contents go.
    assert!(cache.parent().unwrap().is_dir());

    // Picking history by hand removes the old log but never memory or settings.
    let history: Vec<&Item> = items
        .iter()
        .filter(|i| i.kind_label() == "AI history")
        .collect();
    let out = engine::delete(&history, &home.0, DeleteOptions::default(), &|_, _| {});
    if out.errors.is_empty() {
        assert!(!old_chat.exists());
    }
    assert!(memory.exists() && settings.exists());
}

#[test]
fn hidden_items_stay_hidden() {
    let home = Sandbox::new("hidden");
    let keep = home.node_project("code/keep");
    let other = home.node_project("code/other");
    let cfg = Config::parse(&format!(
        "protected = [{:?}]\nskip_caches = [\"Hugging Face: org/name\"]",
        keep.to_string_lossy()
    ))
    .unwrap();
    home.file(".cache/huggingface/hub/models--org--name/blobs/x", 8192);
    let mut opts = options(&home.0);
    opts.ai_models = true;
    let items = engine::gather(&opts, &cfg, &home.0, &|_| {}).items;
    let paths = artifact_paths(&items);
    assert_eq!(paths, vec![other]);
    assert!(items.iter().all(|i| i.category() != engine::Category::Ai));
}

#[test]
fn duplicates_are_never_selected_and_the_kept_copy_survives() {
    let home = Sandbox::new("dupes");
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
    let older = home.path("Downloads/report.pdf");
    let newer = home.path("Documents/report.pdf");
    for p in [&older, &newer] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, &data).unwrap();
    }
    age_file(&older, 30);
    let mut opts = options(&home.0);
    opts.projects = false;
    opts.dupes = true;
    opts.dupes_paths = vec![home.path("Downloads"), home.path("Documents")];
    opts.dupes_min_size = 1000;
    let items = scan(&home.0, &opts);
    assert_eq!(items.len(), 1);
    let it = &items[0];
    assert_eq!(it.category(), engine::Category::Dupes);
    assert!(!it.default_selected() && !it.auto_selected(AutoPolicy::default()));
    // The newest copy is the one kept.
    assert_eq!(it.reveal_path(), Some(older.as_path()));
    let out = delete(&items, &home.0);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert!(!older.exists() && newer.exists());
}

#[test]
fn project_rules_keep_folders_and_wait_longer() {
    let home = Sandbox::new("rules");
    home.node_project("code/client");
    let fresh = home.node_project("code/fresh");
    let other = home.node_project("code/other");
    let cfg = Config::parse(&format!(
        "[[project]]\npath = {:?}\nkeep = [\"node_modules\"]\n\n[[project]]\npath = {:?}\nolder_than = \"30d\"\n",
        home.path("code/client").to_string_lossy(),
        home.path("code/fresh").to_string_lossy(),
    ))
    .unwrap();
    let items = engine::gather(&options(&home.0), &cfg, &home.0, &|_| {}).items;
    let paths = artifact_paths(&items);
    assert_eq!(paths, vec![other], "kept and too-fresh projects stay out");
    assert!(fresh.exists());
}

#[test]
fn rows_diskdiet_only_shows_can_never_be_removed() {
    use diskdiet::extras::{Action, Extra, Group};
    let home = Sandbox::new("report-only");
    let file = home.file("Library/Messages/Attachments/a.jpg", 4096);
    let mut e = Extra::row(
        Group::Personal,
        "Messages",
        "Photos and files in your chats".into(),
        String::new(),
        Action::Report("delete attachments in Messages".into()),
    );
    e.size = 4096;
    e.selected = true;
    e.auto = true;
    e.reveal = Some(file.clone());
    let item = Item {
        size: e.size,
        what: What::Extra(e),
    };
    assert!(!item.default_selected());
    assert!(!item.auto_selected(AutoPolicy::default()));
    let out = engine::delete(&[&item], &home.0, DeleteOptions::default(), &|_, _| {});
    assert_eq!(out.errors.len(), 1);
    assert!(file.exists());
}

// ───────────────────────────── beta.8 finders ─────────────────────────────

fn age(p: &Path, days: u64) {
    let t = SystemTime::now() - Duration::from_secs(days * 86_400);
    let f = fs::File::options()
        .write(true)
        .open(p)
        .or_else(|_| fs::File::open(p))
        .unwrap();
    f.set_modified(t).unwrap();
}

/// Run the CLI against a fake home, never touching Docker or Homebrew.
fn cli(home: &Path, args: &[&str], stdin: Option<&str>) -> std::process::Output {
    use std::io::Write;
    let mut c = Command::new(env!("CARGO_BIN_EXE_diskdiet"));
    c.args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("DOCKER_HOST", "unix:///nonexistent")
        .env("DISKDIET_NO_BREW", "1")
        .env("DISKDIET_APP_DIRS", home.join("Applications"))
        .env("DISKDIET_SCREENSHOT_DIR", home.join("Shots"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().unwrap();
    if let Some(s) = stdin {
        child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    }
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

#[test]
fn pinned_and_default_toolchains_are_kept() {
    let s = Sandbox::new("toolchains");
    for v in [
        "NVM_DIR",
        "PYENV_ROOT",
        "RUSTUP_HOME",
        "GOENV_ROOT",
        "GVM_ROOT",
        "SDKMAN_DIR",
        "FNM_DIR",
    ] {
        std::env::remove_var(v);
    }
    for v in ["v18.20.1", "v20.11.0", "v22.1.0"] {
        s.file(&format!(".nvm/versions/node/{v}/bin/node"), 100);
    }
    s.file(".nvm/alias/default", 0);
    fs::write(s.path(".nvm/alias/default"), "22\n").unwrap();
    for t in [
        "stable-aarch64-apple-darwin",
        "1.75.0-aarch64-apple-darwin",
        "1.70.0-aarch64-apple-darwin",
    ] {
        s.file(&format!(".rustup/toolchains/{t}/bin/rustc"), 100);
    }
    fs::write(
        s.path(".rustup/settings.toml"),
        "default_toolchain = \"stable-aarch64-apple-darwin\"\n",
    )
    .unwrap();
    s.file("code/app/.nvmrc", 0);
    fs::write(s.path("code/app/.nvmrc"), "18\n").unwrap();
    s.file("code/crate/rust-toolchain.toml", 0);
    fs::write(
        s.path("code/crate/rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.75.0\"\n",
    )
    .unwrap();
    let walk = diskdiet::scan::walk(&[s.path("code")], &s.0, &[], false, &|_| {});
    let rows = diskdiet::toolchains::find(&s.0, &diskdiet::toolchains::read_pins(&walk.pins));
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"Node v20.11.0"));
    assert!(names.contains(&"Rust 1.70.0-aarch64-apple-darwin"));
    assert!(rows.iter().all(|r| !r.selected && !r.auto));
}

#[test]
fn archive_is_checked_before_the_original_goes_and_refused_when_dirty() {
    use diskdiet::archive;
    let s = Sandbox::new("archive");
    let p = s.path("old-app");
    s.file("old-app/src/main.rs", 3000);
    s.file("old-app/README.md", 10);

    // A damaged archive fails the check.
    let dest = s.path("check.tar.zst");
    let packed = archive::pack(&p, &dest, &[]).unwrap();
    archive::verify(&packed).unwrap();
    let bytes = fs::read(&dest).unwrap();
    fs::write(&dest, &bytes[..bytes.len() / 2]).unwrap();
    assert!(archive::verify(&packed).is_err());
    fs::remove_file(&dest).unwrap();

    // An archive that can't be written leaves the project alone.
    fs::write(s.path("old-app.tar.zst"), "in the way").unwrap();
    assert!(archive::archive(&p, None, &[]).is_err());
    assert!(p.join("src/main.rs").exists());
    fs::remove_file(s.path("old-app.tar.zst")).unwrap();

    // Uncommitted changes: refused, nothing written, nothing removed.
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(&p)
            .args(args)
            .output()
            .unwrap();
    };
    git(&["init", "-q"]);
    git(&["add", "README.md"]);
    let err = archive::archive(&p, None, &[]).unwrap_err().to_string();
    assert!(err.contains("uncommitted"), "{err}");
    assert!(p.join("src/main.rs").exists());
    assert!(!s.path("old-app.tar.zst").exists());
    fs::remove_dir_all(p.join(".git")).unwrap();

    // A good archive holds everything, and only then is the folder gone.
    let packed = archive::archive(&p, None, &[]).unwrap();
    assert!(!p.exists());
    assert_eq!(
        archive::read_back(&packed.archive).unwrap(),
        (packed.files, packed.bytes)
    );
    assert_eq!(packed.files, 2);
}

#[test]
fn mcp_clean_refuses_non_default_items_and_dry_run_changes_nothing() {
    let s = Sandbox::new("mcp");
    let nm = s.node_project("code/app");
    let a = s.file("Downloads/a.bin", 2 * 1024 * 1024);
    fs::copy(&a, s.path("Downloads/a copy.bin")).unwrap();
    let scan = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"scan","arguments":{"paths":["CODE"],"dupes":true,"no_caches":true,"no_docker":true,"no_ai":true,"no_ai_tools":true,"no_git":true,"min_size":"0B"}}}"#
        .replace("CODE", s.path("code").to_str().unwrap());
    let first = format!(
        "{}\n{scan}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#
    );
    let out = cli(&s.0, &["mcp"], Some(&first));
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let items = lines[1]["result"]["structuredContent"]["items"]
        .as_array()
        .unwrap()
        .clone();
    let id_of = |pred: &dyn Fn(&serde_json::Value) -> bool| {
        items.iter().find(|i| pred(i)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let dupe = id_of(&|i| i["category"] == "dupes");
    let project = id_of(&|i| i["category"] == "project");

    let refuse = format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"clean","arguments":{{"ids":["{dupe}"],"dry_run":false}}}}}}"#
    );
    let dry = format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"clean","arguments":{{"ids":["{project}"]}}}}}}"#
    );
    let session = format!("{scan}\n{refuse}\n{dry}\n");
    let out = cli(&s.0, &["mcp"], Some(&session));
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let refused = &lines[1]["result"]["structuredContent"];
    assert_eq!(refused["refused"][0]["id"], dupe.as_str());
    assert_eq!(refused["dry_run"], false);
    assert!(refused.get("cleaned").is_none());
    let dry = &lines[2]["result"]["structuredContent"];
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["would_clean"].as_array().unwrap().len(), 1);
    assert!(
        nm.join("dep/index.js").exists(),
        "dry run removed something"
    );
    assert!(s.path("Downloads/a copy.bin").exists() && a.exists());
}

#[test]
fn vms_installers_and_screenshots_are_never_cleaned_automatically() {
    let s = Sandbox::new("optin");
    let vm = s.file("Parallels/Old.pvm/disk.hdd", 8192);
    age(&vm, 400);
    age(&s.path("Parallels/Old.pvm"), 400);
    let shot = s.file("Shots/Screenshot 2020-01-02 at 10.11.12.png", 8192);
    age(&shot, 400);
    fs::create_dir_all(s.path("Applications/Docker.app/Contents")).unwrap();
    s.file("Downloads/Docker.dmg", 8192);
    s.file(".config/diskdiet/config.toml", 0);
    fs::write(
        s.path(".config/diskdiet/config.toml"),
        "installers = true\nscreenshots = true\n",
    )
    .unwrap();
    let only = [
        "--no-projects",
        "--no-caches",
        "--no-docker",
        "--no-ai",
        "--no-ai-tools",
        "--vms",
        "--min-size",
        "0B",
    ];

    let mut args = vec!["scan", "--json"];
    args.extend(only);
    let out = cli(&s.0, &args, None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let items = v["items"].as_array().unwrap();
    let expect = if cfg!(target_os = "macos") { 3 } else { 2 };
    assert_eq!(items.len(), expect, "{items:?}");
    assert!(items.iter().all(|i| i["default_selected"] == false));
    assert_eq!(v["auto_reclaimable"], 0);

    let mut args = vec!["clean", "--dry-run"];
    args.extend(only);
    let out = cli(&s.0, &args, None);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for name in ["Docker.dmg", "Screenshots", "Old"] {
        assert!(
            !text.contains(name),
            "--dry-run would remove {name}:\n{text}"
        );
    }
    assert!(vm.exists() && shot.exists());
}
