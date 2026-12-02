//! Old language toolchain versions: Node (nvm, fnm), Python (pyenv), Rust
//! (rustup), Go (goenv, gvm) and SDKMAN! candidates (Java, Gradle, ...).
//!
//! The tool's default version and every version a project under the scanned
//! folders pins (`.nvmrc`, `.python-version`, `rust-toolchain.toml`, ...)
//! are never listed. The rest is shown but never selected for you.

use std::fs;
use std::path::{Path, PathBuf};

use crate::extras::{name, newest_mtime, pretty, size_of, subdirs, Action, Extra, Group};
use crate::util::has_command;

/// Versions that projects pin, read from their pin files.
#[derive(Default, Debug, Clone)]
pub struct Pins {
    pub node: Vec<String>,
    pub python: Vec<String>,
    pub rust: Vec<String>,
    pub go: Vec<String>,
    /// (candidate, version), e.g. ("java", "21.0.2-tem").
    pub sdk: Vec<(String, String)>,
}

/// Read pin files found by the scan walk (`scan::PIN_FILES`).
pub fn read_pins(files: &[PathBuf]) -> Pins {
    let mut p = Pins::default();
    for f in files {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        match name(f).as_str() {
            ".nvmrc" | ".node-version" => p.node.extend(first_line(&text)),
            ".python-version" => p.python.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(String::from),
            ),
            "rust-toolchain" | "rust-toolchain.toml" => p.rust.extend(rust_channel(&text)),
            "go.mod" => p.go.extend(go_versions(&text)),
            ".sdkmanrc" => p.sdk.extend(sdkmanrc(&text)),
            _ => {}
        }
    }
    p
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
}

/// `[toolchain] channel = "1.80.0"`, or the old one-line `rust-toolchain`.
pub fn rust_channel(text: &str) -> Option<String> {
    if let Ok(t) = text.parse::<toml::Table>() {
        if let Some(c) = t
            .get("toolchain")
            .and_then(|t| t.get("channel"))
            .and_then(|c| c.as_str())
        {
            return Some(c.to_string());
        }
    }
    first_line(text).filter(|l| !l.contains('=') && !l.starts_with('['))
}

/// `toolchain go1.22.1` exactly, and the `go 1.22.0` line as "1.22".
pub fn go_versions(text: &str) -> Vec<String> {
    let mut v = Vec::new();
    for l in text.lines().map(str::trim) {
        if let Some(t) = l.strip_prefix("toolchain ") {
            v.push(t.trim().trim_start_matches("go").to_string());
        } else if let Some(g) = l.strip_prefix("go ") {
            let mm: Vec<&str> = g.trim().split('.').take(2).collect();
            v.push(mm.join("."));
        }
    }
    v
}

/// `java=21.0.2-tem` lines.
pub fn sdkmanrc(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (c, v) = l.split_once('=')?;
            Some((c.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

/// "v18.20.1" / "go1.22.1" / "18.20.1" matches the pin "18", "18.20" or
/// "18.20.1" (after dropping the "v" / "go" prefix).
pub fn version_matches(version: &str, pin: &str) -> bool {
    let strip = |s: &str| {
        s.trim()
            .trim_start_matches("go")
            .trim_start_matches('v')
            .to_string()
    };
    let (v, p) = (strip(version), strip(pin));
    !p.is_empty() && (v == p || v.starts_with(&format!("{p}.")))
}

/// Rustup folder names carry the host: "1.80.0-aarch64-apple-darwin".
pub fn rust_matches(dir: &str, pin: &str) -> bool {
    dir == pin || dir.starts_with(&format!("{pin}-")) || dir.starts_with(&format!("{pin}."))
}

fn env_dir(var: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
}

fn read_trim(p: &Path) -> Vec<String> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

/// A symlink's target folder name (fnm's and SDKMAN!'s "default"/"current").
fn link_name(p: &Path) -> Option<String> {
    let t = fs::read_link(p).ok()?;
    let n = t.file_name()?.to_string_lossy().into_owned();
    // fnm: aliases/default -> node-versions/v18.20.1/installation
    if n == "installation" {
        return t
            .parent()?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
    }
    Some(n)
}

fn row(
    tool: &'static str,
    lang: &str,
    version: &str,
    dir: PathBuf,
    action: Action,
    home: &Path,
) -> Extra {
    let mut r = Extra::row(
        Group::Dev,
        tool,
        format!("{lang} {version}"),
        pretty(&dir, home),
        action,
    );
    r.size = size_of(&dir);
    r.modified = newest_mtime(&dir);
    r.reveal = Some(dir);
    r.warn = Some(format!(
        "old {lang} version: not the default, and no project in the scanned folders pins it"
    ));
    r
}

/// Remove with the tool's own command when it's installed, else the folder.
fn action(cmd: Option<(&str, Vec<String>)>, dir: &Path) -> Action {
    match cmd {
        Some((program, args)) if has_command(program) => Action::Command {
            program: program.into(),
            args,
            cwd: None,
        },
        _ => Action::Remove(vec![dir.to_path_buf()]),
    }
}

/// nvm's `lts/<name>` aliases point at a version (sometimes via another alias).
fn resolve_nvm(nvm: &Path, pin: &str) -> Option<String> {
    let mut p = pin.to_string();
    for _ in 0..4 {
        if p.trim_start_matches('v')
            .starts_with(|c: char| c.is_ascii_digit())
        {
            return Some(p);
        }
        p = first_line(&fs::read_to_string(nvm.join("alias").join(&p)).ok()?)?;
    }
    None
}

pub fn find(home: &Path, pins: &Pins) -> Vec<Extra> {
    let mut out = Vec::new();

    // Node: nvm
    let nvm = env_dir("NVM_DIR", home.join(".nvm"));
    let versions = subdirs(&nvm.join("versions/node"));
    if !versions.is_empty() {
        let default = crate::util::nvm_default_bin(home)
            .and_then(|b| b.parent().map(name))
            .unwrap_or_default();
        let resolved: Vec<Option<String>> =
            pins.node.iter().map(|p| resolve_nvm(&nvm, p)).collect();
        // A pin we can't resolve ("node", "lts/*" without alias files) keeps everything.
        if !resolved.iter().any(Option::is_none) {
            for d in versions {
                let v = name(&d);
                if v == default || resolved.iter().flatten().any(|p| version_matches(&v, p)) {
                    continue;
                }
                let a = action(None, &d);
                out.push(row("nvm", "Node", &v, d, a, home));
            }
        }
    }

    // Node: fnm
    let fnm = std::env::var_os("FNM_DIR").map(PathBuf::from).or_else(|| {
        [
            home.join("Library/Application Support/fnm"),
            home.join(".local/share/fnm"),
            home.join(".fnm"),
        ]
        .into_iter()
        .find(|p| p.is_dir())
    });
    if let Some(fnm) = fnm {
        let default = link_name(&fnm.join("aliases/default")).unwrap_or_default();
        let unresolved = pins.node.iter().any(|p| {
            !p.trim_start_matches('v')
                .starts_with(|c: char| c.is_ascii_digit())
        });
        for d in subdirs(&fnm.join("node-versions")) {
            let v = name(&d);
            if unresolved || v == default || pins.node.iter().any(|p| version_matches(&v, p)) {
                continue;
            }
            let a = action(
                Some((
                    "fnm",
                    vec!["uninstall".into(), v.trim_start_matches('v').into()],
                )),
                &d,
            );
            out.push(row("fnm", "Node", &v, d, a, home));
        }
    }

    // Python: pyenv
    let pyenv = env_dir("PYENV_ROOT", home.join(".pyenv"));
    let global = read_trim(&pyenv.join("version"));
    for d in subdirs(&pyenv.join("versions")) {
        let v = name(&d);
        if global.contains(&v) || pins.python.iter().any(|p| version_matches(&v, p)) {
            continue;
        }
        let a = action(
            Some(("pyenv", vec!["uninstall".into(), "-f".into(), v.clone()])),
            &d,
        );
        out.push(row("pyenv", "Python", &v, d, a, home));
    }

    // Rust: rustup
    let rustup = env_dir("RUSTUP_HOME", home.join(".rustup"));
    let toolchains = subdirs(&rustup.join("toolchains"));
    if !toolchains.is_empty() {
        let keep =
            rustup_keep(&fs::read_to_string(rustup.join("settings.toml")).unwrap_or_default());
        for d in toolchains {
            let v = name(&d);
            if keep.iter().chain(&pins.rust).any(|p| rust_matches(&v, p)) {
                continue;
            }
            let a = action(
                Some((
                    "rustup",
                    vec!["toolchain".into(), "uninstall".into(), v.clone()],
                )),
                &d,
            );
            out.push(row("rustup", "Rust", &v, d, a, home));
        }
    }

    // Go: goenv and gvm
    let goenv = env_dir("GOENV_ROOT", home.join(".goenv"));
    let global = read_trim(&goenv.join("version"));
    for d in subdirs(&goenv.join("versions")) {
        let v = name(&d);
        if global.contains(&v) || pins.go.iter().any(|p| version_matches(&v, p)) {
            continue;
        }
        let a = action(
            Some(("goenv", vec!["uninstall".into(), "-f".into(), v.clone()])),
            &d,
        );
        out.push(row("goenv", "Go", &v, d, a, home));
    }
    let gvm = env_dir("GVM_ROOT", home.join(".gvm"));
    let default =
        gvm_default(&fs::read_to_string(gvm.join("environments/default")).unwrap_or_default());
    for d in subdirs(&gvm.join("gos")) {
        let v = name(&d);
        if Some(&v) == default.as_ref() || pins.go.iter().any(|p| version_matches(&v, p)) {
            continue;
        }
        let a = action(None, &d);
        out.push(row("gvm", "Go", &v, d, a, home));
    }

    // SDKMAN!
    let sdkman = env_dir("SDKMAN_DIR", home.join(".sdkman"));
    for cand in subdirs(&sdkman.join("candidates")) {
        let c = name(&cand);
        let current = link_name(&cand.join("current"));
        for d in subdirs(&cand) {
            let v = name(&d);
            if v == "current"
                || Some(&v) == current.as_ref()
                || pins.sdk.iter().any(|(pc, pv)| *pc == c && *pv == v)
            {
                continue;
            }
            let a = action(None, &d);
            out.push(row("SDKMAN!", &c, &v, d, a, home));
        }
    }
    out
}

/// `default_toolchain` and every `[overrides]` value of rustup's settings.toml.
pub fn rustup_keep(text: &str) -> Vec<String> {
    let Ok(t) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut v: Vec<String> = t
        .get("default_toolchain")
        .and_then(|d| d.as_str())
        .map(String::from)
        .into_iter()
        .collect();
    if let Some(o) = t.get("overrides").and_then(|o| o.as_table()) {
        v.extend(o.values().filter_map(|x| x.as_str()).map(String::from));
    }
    v
}

/// gvm's default environment file names `.../gos/go1.21.5`.
pub fn gvm_default(text: &str) -> Option<String> {
    let i = text.find("gos/")?;
    let rest = &text[i + 4..];
    let end = rest
        .find(|c: char| c == '"' || c == '/' || c == '\'' || c.is_whitespace())
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pin_files() {
        assert_eq!(
            rust_channel("[toolchain]\nchannel = \"1.80.0\"\n").as_deref(),
            Some("1.80.0")
        );
        assert_eq!(
            rust_channel("nightly-2024-01-01\n").as_deref(),
            Some("nightly-2024-01-01")
        );
        assert_eq!(
            go_versions("module x\n\ngo 1.22.0\n\ntoolchain go1.22.1\n"),
            vec!["1.22", "1.22.1"]
        );
        assert_eq!(
            sdkmanrc("# x\njava=21.0.2-tem\ngradle = 8.5\n"),
            vec![
                ("java".to_string(), "21.0.2-tem".to_string()),
                ("gradle".to_string(), "8.5".to_string())
            ]
        );
        assert_eq!(
            rustup_keep("default_toolchain = \"stable-aarch64-apple-darwin\"\n[overrides]\n\"/p\" = \"1.75.0-aarch64-apple-darwin\"\n"),
            vec!["stable-aarch64-apple-darwin", "1.75.0-aarch64-apple-darwin"]
        );
        assert_eq!(
            gvm_default("export GOROOT; GOROOT=\"$GVM_ROOT/gos/go1.21.5\"\n").as_deref(),
            Some("go1.21.5")
        );
    }

    #[test]
    fn version_matching() {
        assert!(version_matches("v18.20.1", "18"));
        assert!(version_matches("v18.20.1", "v18.20"));
        assert!(!version_matches("v180.1.0", "18"));
        assert!(version_matches("go1.22.1", "1.22"));
        assert!(version_matches("3.11.4", "3.11"));
        assert!(!version_matches("3.1.4", "3.11"));
        assert!(rust_matches("1.80.0-aarch64-apple-darwin", "1.80.0"));
        assert!(rust_matches("1.80.1-aarch64-apple-darwin", "1.80"));
        assert!(rust_matches("stable-aarch64-apple-darwin", "stable"));
        assert!(!rust_matches("1.800.0-x", "1.80"));
    }
}
