//! Scheduled background jobs: a launchd agent on macOS, systemd user timers on
//! Linux. Two jobs are supported: `clean` (periodic cleanup) and `alert`
//! (low free-space notification).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

pub struct Job {
    /// "clean" or "alert".
    pub name: &'static str,
    pub every: Duration,
    /// Arguments after the executable.
    pub args: Vec<String>,
}

pub const JOB_NAMES: &[&str] = &["clean", "alert"];

/// What the periodic cleanup job does. The desktop app and
/// `diskdiet service install` both build the job from this.
#[derive(Clone, Debug, PartialEq)]
pub struct CleanPlan {
    pub paths: Vec<PathBuf>,
    pub every: Duration,
    /// e.g. "14d"
    pub older_than: String,
    pub docker: bool,
    pub caches: bool,
    pub trash: bool,
    /// Show a notification after cleaning (when it freed 100 MB or more).
    pub notify: bool,
}

impl CleanPlan {
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![
            "clean".to_string(),
            "--yes".into(),
            "--older-than".into(),
            self.older_than.clone(),
        ];
        if !self.docker {
            args.push("--no-docker".into());
        }
        if !self.caches {
            args.push("--no-caches".into());
        }
        if self.trash {
            args.push("--trash".into());
        }
        if self.notify {
            args.push("--notify".into());
        }
        args.extend(self.paths.iter().map(|p| p.to_string_lossy().into_owned()));
        args
    }

    pub fn job(&self) -> Job {
        Job {
            name: "clean",
            every: self.every,
            args: self.args(),
        }
    }

    /// Read a plan back from an installed job's arguments.
    pub fn from_args(args: &[String], every: Duration) -> Option<Self> {
        let mut it = args.iter().skip_while(|a| *a != "clean").skip(1);
        let mut plan = CleanPlan {
            paths: Vec::new(),
            every,
            older_than: "0d".into(),
            docker: true,
            caches: true,
            trash: false,
            notify: false,
        };
        let mut seen = false;
        while let Some(a) = it.next() {
            seen = true;
            match a.as_str() {
                "--older-than" => plan.older_than = it.next()?.clone(),
                "--no-docker" => plan.docker = false,
                "--no-caches" => plan.caches = false,
                "--trash" => plan.trash = true,
                "--notify" => plan.notify = true,
                a if a.starts_with('-') => {}
                p => plan.paths.push(PathBuf::from(p)),
            }
        }
        seen.then_some(plan)
    }
}

/// An installed job as read back from launchd / systemd files.
#[derive(Clone, Debug)]
pub struct Installed {
    pub every: Duration,
    /// Arguments after the executable.
    pub args: Vec<String>,
}

/// The low-space alert threshold, when the alert job is installed.
pub fn alert_below(home: &Path) -> Option<u64> {
    let j = read(home, "alert")?;
    let i = j.args.iter().position(|a| a == "--below")?;
    crate::util::parse_size(j.args.get(i + 1)?).ok()
}

/// The threshold the forecast and the menu bar icon use: the alert's, or 20 GB.
pub fn low_space_threshold(home: &Path) -> u64 {
    alert_below(home).unwrap_or(20 * 1024 * 1024 * 1024)
}

/// The `diskdiet` command to run in the background: this program when it is
/// the CLI, otherwise the CLI next to it (inside the app bundle, Homebrew's
/// bin folder or /usr/bin), never the desktop app itself.
pub fn cli_exe() -> Result<PathBuf> {
    let me = std::env::current_exe()?.canonicalize()?;
    if me.file_name().is_some_and(|n| n == "diskdiet") {
        return Ok(me);
    }
    let mut candidates: Vec<PathBuf> = me
        .parent()
        .map(|d| d.join("diskdiet"))
        .into_iter()
        .collect();
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("diskdiet")));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow::anyhow!("couldn't find the diskdiet command next to the app"))
}

fn exe() -> Result<PathBuf> {
    let exe = cli_exe()?;
    let s = exe.to_string_lossy();
    if s.contains("/target/debug/") || s.contains("/target/release/") {
        eprintln!(
            "warning: the service will run {s}\n         install the binary first (`make install`) so it survives `cargo clean`."
        );
    }
    Ok(exe)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use anyhow::{bail, Context};
    use std::fs;
    use std::process::Command;

    fn label(job: &str) -> String {
        // Keep the original label for the cleanup job so upgrades replace it.
        if job == "clean" {
            "dev.diskdiet.agent".into()
        } else {
            format!("dev.diskdiet.{job}")
        }
    }

    fn plist_path(home: &Path, job: &str) -> PathBuf {
        home.join("Library/LaunchAgents")
            .join(format!("{}.plist", label(job)))
    }

    fn log_path(home: &Path) -> PathBuf {
        home.join("Library/Logs/diskdiet.log")
    }

    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    pub fn install(home: &Path, job: &Job) -> Result<()> {
        let exe = exe()?;
        let mut args = vec![exe.to_string_lossy().into_owned()];
        args.extend(job.args.iter().cloned());
        let args_xml: String = args
            .iter()
            .map(|a| format!("\n    <string>{}</string>", xml_escape(a)))
            .collect();
        let log = xml_escape(&log_path(home).to_string_lossy());
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>{args_xml}
  </array>
  <key>StartInterval</key>
  <integer>{secs}</integer>
  <key>RunAtLoad</key>
  <false/>
  <key>LowPriorityIO</key>
  <true/>
  <key>Nice</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
            label = label(job.name),
            secs = job.every.as_secs()
        );
        let path = plist_path(home, job.name);
        fs::create_dir_all(path.parent().unwrap())?;
        let _ = Command::new("launchctl").arg("unload").arg(&path).output();
        fs::write(&path, plist).with_context(|| format!("writing {}", path.display()))?;
        let out = Command::new("launchctl")
            .args(["load", "-w"])
            .arg(&path)
            .output()?;
        if !out.status.success() {
            bail!(
                "launchctl load failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        println!("Installed '{}' job: {}", job.name, path.display());
        println!("  Runs: {}", args.join(" "));
        println!("  Logs: {}", log_path(home).display());
        Ok(())
    }

    /// Remove one job. Returns false when it wasn't installed.
    pub fn remove(home: &Path, job: &str) -> Result<bool> {
        let path = plist_path(home, job);
        if !path.exists() {
            return Ok(false);
        }
        let _ = Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&path)
            .output();
        fs::remove_file(&path)?;
        Ok(true)
    }

    pub fn read(home: &Path, job: &str) -> Option<Installed> {
        let text = fs::read_to_string(plist_path(home, job)).ok()?;
        Some(Installed {
            every: Duration::from_secs(plist_interval(&text)?),
            args: plist_args(&text).into_iter().skip(1).collect(),
        })
    }

    pub fn uninstall(home: &Path) -> Result<()> {
        let mut any = false;
        for job in JOB_NAMES {
            if remove(home, job)? {
                println!("Removed {}", plist_path(home, job).display());
                any = true;
            }
        }
        if !any {
            println!("Service is not installed.");
        }
        Ok(())
    }

    pub fn status(home: &Path) -> Result<()> {
        for job in JOB_NAMES {
            let path = plist_path(home, job);
            if !path.exists() {
                println!("{job:<6} not installed");
                continue;
            }
            let loaded = Command::new("launchctl")
                .args(["list", &label(job)])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            println!(
                "{job:<6} installed, {} ({})",
                if loaded { "loaded" } else { "NOT loaded" },
                path.display()
            );
        }
        println!("Logs: {}", log_path(home).display());
        Ok(())
    }
}

/// The menu bar icon's login item (macOS): a launchd agent that starts
/// `diskdiet-menubar` when you log in.
pub mod menubar {
    use std::path::{Path, PathBuf};

    use anyhow::Result;

    pub const LABEL: &str = "dev.diskdiet.menubar";

    pub fn plist_path(home: &Path) -> PathBuf {
        home.join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }

    /// Linux: the desktop autostart entry.
    pub fn autostart_path(home: &Path) -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
            .join("autostart/diskdiet-menubar.desktop")
    }

    pub fn installed(home: &Path) -> bool {
        if cfg!(target_os = "macos") {
            plist_path(home).exists()
        } else {
            autostart_path(home).exists()
        }
    }

    /// The menu bar program next to this one, if it's there.
    pub fn exe() -> Option<PathBuf> {
        let me = std::env::current_exe().ok()?.canonicalize().ok()?;
        if me.file_name().is_some_and(|n| n == "diskdiet-menubar") {
            return Some(me);
        }
        let p = me.parent()?.join("diskdiet-menubar");
        p.is_file().then_some(p)
    }

    /// Start at login, and start now unless `start_now` is false.
    #[cfg(target_os = "macos")]
    pub fn install(home: &Path, exe: &Path, start_now: bool) -> Result<()> {
        use std::process::Command;
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#,
            esc(&exe.to_string_lossy())
        );
        let path = plist_path(home);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, plist)?;
        if start_now {
            let _ = Command::new("launchctl").arg("unload").arg(&path).output();
            Command::new("launchctl")
                .args(["load", "-w"])
                .arg(&path)
                .output()?;
        }
        Ok(())
    }

    /// Stop starting at login. With `quit`, also close the running icon.
    #[cfg(target_os = "macos")]
    pub fn uninstall(home: &Path, quit: bool) -> Result<()> {
        use std::process::Command;
        let path = plist_path(home);
        if quit && path.exists() {
            let _ = Command::new("launchctl")
                .args(["unload", "-w"])
                .arg(&path)
                .output();
        }
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        if quit {
            let _ = Command::new("pkill")
                .args(["-x", "diskdiet-menubar"])
                .output();
        }
        Ok(())
    }

    /// Start at login (desktop autostart), and start now unless `start_now` is false.
    #[cfg(not(target_os = "macos"))]
    pub fn install(home: &Path, exe: &Path, start_now: bool) -> Result<()> {
        let path = autostart_path(home);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(
            &path,
            format!(
                "[Desktop Entry]\nType=Application\nName=Disk Diet tray icon\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
                exe.display()
            ),
        )?;
        if start_now {
            std::process::Command::new(exe).spawn()?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn uninstall(home: &Path, quit: bool) -> Result<()> {
        let path = autostart_path(home);
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        if quit {
            let _ = std::process::Command::new("pkill")
                .args(["-x", "diskdiet-menubar"])
                .output();
        }
        Ok(())
    }
}

/// `StartInterval` from a launchd plist.
pub fn plist_interval(text: &str) -> Option<u64> {
    let rest = &text[text.find("<key>StartInterval</key>")?..];
    let start = rest.find("<integer>")? + "<integer>".len();
    let end = rest.find("</integer>")?;
    rest[start..end].trim().parse().ok()
}

/// `ProgramArguments` from a launchd plist, unescaped.
pub fn plist_args(text: &str) -> Vec<String> {
    let Some(at) = text.find("<key>ProgramArguments</key>") else {
        return Vec::new();
    };
    let rest = &text[at..];
    let end = rest.find("</array>").unwrap_or(rest.len());
    rest[..end]
        .split("<string>")
        .skip(1)
        .filter_map(|s| s.split("</string>").next())
        .map(|s| {
            s.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        })
        .collect()
}

/// Split a systemd `ExecStart=` line written by `install`.
pub fn split_exec(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut esc, mut any) = (false, false, false);
    for c in line.chars() {
        if esc {
            cur.push(c);
            esc = false;
        } else if c == '\\' && quoted {
            esc = true;
        } else if c == '"' {
            quoted = !quoted;
            any = true;
        } else if c.is_whitespace() && !quoted {
            if any || !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            any = false;
        } else {
            cur.push(c);
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use anyhow::bail;
    use std::fs;
    use std::process::Command;

    fn unit_dir(home: &Path) -> PathBuf {
        home.join(".config/systemd/user")
    }

    fn unit(job: &str) -> String {
        if job == "clean" {
            "diskdiet".into()
        } else {
            format!("diskdiet-{job}")
        }
    }

    fn systemctl(args: &[&str]) -> Result<()> {
        let out = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .output()?;
        if !out.status.success() {
            bail!(
                "systemctl --user {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }

    fn shell_quote(s: &str) -> String {
        if s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=".contains(c))
        {
            s.to_string()
        } else {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
        }
    }

    pub fn install(home: &Path, job: &Job) -> Result<()> {
        let exe = exe()?;
        let mut args = vec![exe.to_string_lossy().into_owned()];
        args.extend(job.args.iter().cloned());
        let cmd: Vec<String> = args.iter().map(|a| shell_quote(a)).collect();
        let dir = unit_dir(home);
        let name = unit(job.name);
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join(format!("{name}.service")),
            format!(
                "[Unit]\nDescription=diskdiet {}\n\n[Service]\nType=oneshot\nNice=10\nIOSchedulingClass=idle\nExecStart={}\n",
                job.name,
                cmd.join(" ")
            ),
        )?;
        fs::write(
            dir.join(format!("{name}.timer")),
            format!(
                "[Unit]\nDescription=Run diskdiet {} periodically\n\n[Timer]\nOnBootSec=15min\nOnUnitActiveSec={}s\n\n[Install]\nWantedBy=timers.target\n",
                job.name,
                job.every.as_secs()
            ),
        )?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", &format!("{name}.timer")])?;
        println!("Installed '{}' job in {}", job.name, dir.display());
        println!("  Runs: {}", args.join(" "));
        println!("  Logs: journalctl --user -u {name}.service");
        Ok(())
    }

    pub fn remove(home: &Path, job: &str) -> Result<bool> {
        let dir = unit_dir(home);
        let name = unit(job);
        let timer = dir.join(format!("{name}.timer"));
        let existed = timer.exists();
        let _ = systemctl(&["disable", "--now", &format!("{name}.timer")]);
        let _ = fs::remove_file(dir.join(format!("{name}.service")));
        let _ = fs::remove_file(timer);
        let _ = systemctl(&["daemon-reload"]);
        Ok(existed)
    }

    pub fn read(home: &Path, job: &str) -> Option<Installed> {
        let dir = unit_dir(home);
        let name = unit(job);
        let service = fs::read_to_string(dir.join(format!("{name}.service"))).ok()?;
        let timer = fs::read_to_string(dir.join(format!("{name}.timer"))).ok()?;
        let exec = service.lines().find_map(|l| l.strip_prefix("ExecStart="))?;
        let secs = timer
            .lines()
            .find_map(|l| l.strip_prefix("OnUnitActiveSec="))?
            .trim()
            .trim_end_matches('s')
            .parse()
            .ok()?;
        Some(Installed {
            every: Duration::from_secs(secs),
            args: split_exec(exec).into_iter().skip(1).collect(),
        })
    }

    pub fn uninstall(home: &Path) -> Result<()> {
        for job in JOB_NAMES {
            remove(home, job)?;
        }
        println!("Service removed.");
        Ok(())
    }

    pub fn status(_home: &Path) -> Result<()> {
        let _ = Command::new("systemctl")
            .args(["--user", "list-timers", "diskdiet*"])
            .status();
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    use super::*;
    use anyhow::bail;

    pub fn install(_: &Path, _: &Job) -> Result<()> {
        let _ = exe();
        bail!("background service is only supported on macOS and Linux")
    }
    pub fn remove(_: &Path, _: &str) -> Result<bool> {
        Ok(false)
    }
    pub fn read(_: &Path, _: &str) -> Option<Installed> {
        None
    }
    pub fn uninstall(_: &Path) -> Result<()> {
        bail!("background service is only supported on macOS and Linux")
    }
    pub fn status(_: &Path) -> Result<()> {
        bail!("background service is only supported on macOS and Linux")
    }
}

pub use imp::{install, read, remove, status, uninstall};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_round_trips() {
        let plan = CleanPlan {
            paths: vec![
                PathBuf::from("/home/u/code"),
                PathBuf::from("/home/u/my projects"),
            ],
            every: Duration::from_secs(7 * 86_400),
            older_than: "14d".into(),
            docker: false,
            caches: true,
            trash: true,
            notify: true,
        };
        let mut args = vec!["/usr/bin/diskdiet".to_string()];
        args.extend(plan.args());
        let back = CleanPlan::from_args(&args, plan.every).unwrap();
        assert_eq!(back, plan);
    }

    #[test]
    fn reads_launchd_plist() {
        let text = "<dict><key>Label</key><string>dev.diskdiet.agent</string><key>ProgramArguments</key><array>\n<string>/opt/diskdiet</string>\n<string>clean</string>\n<string>/Users/u/a &amp; b</string>\n</array><key>StartInterval</key>\n<integer>604800</integer></dict>";
        assert_eq!(plist_interval(text), Some(604_800));
        assert_eq!(
            plist_args(text),
            vec!["/opt/diskdiet", "clean", "/Users/u/a & b"]
        );
    }

    #[test]
    fn splits_systemd_exec() {
        assert_eq!(
            split_exec(r#"/usr/bin/diskdiet clean --yes "/home/u/my \"x\" dir" /home/u/code"#),
            vec![
                "/usr/bin/diskdiet",
                "clean",
                "--yes",
                "/home/u/my \"x\" dir",
                "/home/u/code"
            ]
        );
    }
}
