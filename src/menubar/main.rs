//! Disk Diet menu bar icon (macOS) and tray icon (Linux): free space at a
//! glance, where it's heading, and a few actions. A separate small program
//! so it stays light while it runs all day: scans run in the `diskdiet`
//! command, not in here.

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() {
    eprintln!("The Disk Diet tray icon is only available on macOS and Linux.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

/// Everything both platforms share: the menu, the icon and what the
/// actions do. Each platform only runs the loop that delivers events.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod core {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    use diskdiet::config::Config;
    use diskdiet::forecast;
    use diskdiet::service;
    use diskdiet::util::{disk_space, expand_tilde, human_bytes, now_secs};

    /// Refresh free space this often.
    pub const TICK: Duration = Duration::from_secs(60);
    /// Rescan in the background at most this often, and only on power.
    const RESCAN: Duration = Duration::from_secs(6 * 3600);

    pub enum Ev {
        Menu(MenuEvent),
        Tick,
        Scanned(Option<u64>),
        Cleaned,
    }

    /// How the platform loop gets events back from worker threads.
    pub type Send = Box<dyn Fn(Ev) + std::marker::Send + Sync>;

    struct Items {
        free: MenuItem,
        trend: MenuItem,
        reclaim: MenuItem,
        clean: MenuItem,
        open: MenuItem,
        rescan: MenuItem,
        login: CheckMenuItem,
        quit: MenuItem,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Level {
        Ok,
        Low,
        Critical,
    }

    pub struct App {
        home: PathBuf,
        send: std::sync::Arc<Send>,
        tray: Option<TrayIcon>,
        items: Option<Items>,
        reclaimable: Option<u64>,
        scanned_at: Option<Instant>,
        busy: bool,
        level: Level,
    }

    /// A ring like the app's logo, drawn in code. Template (black) icons
    /// follow the macOS menu bar's light/dark look; colored ones signal low space.
    fn ring(color: [u8; 3], template: bool) -> Icon {
        const N: u32 = 36;
        let mut px = vec![0u8; (N * N * 4) as usize];
        let c = (N as f32 - 1.0) / 2.0;
        for y in 0..N {
            for x in 0..N {
                let (dx, dy) = (x as f32 - c, y as f32 - c);
                let d = (dx * dx + dy * dy).sqrt();
                // Outer ring with a gap at the top right, like a donut chart.
                let angle = dy.atan2(dx).to_degrees();
                let in_ring = (10.0..=16.0).contains(&d) && !(-80.0..=-40.0).contains(&angle);
                let in_dot = d <= 4.0;
                let a = if in_ring || in_dot { 255 } else { 0 };
                let i = ((y * N + x) * 4) as usize;
                let rgb = if template { [0, 0, 0] } else { color };
                px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
            }
        }
        Icon::from_rgba(px, N, N).expect("icon")
    }

    /// The normal icon: a template on macOS, light gray on Linux panels.
    fn normal_icon() -> Icon {
        if cfg!(target_os = "macos") {
            ring([0, 0, 0], true)
        } else {
            ring([200, 200, 200], false)
        }
    }

    fn on_power() -> bool {
        #[cfg(target_os = "macos")]
        {
            Command::new("pmset")
                .args(["-g", "batt"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).contains("'AC Power'"))
                .unwrap_or(true)
        }
        #[cfg(not(target_os = "macos"))]
        {
            // /sys/class/power_supply/*/online is 1 for a plugged-in charger.
            let Ok(rd) = std::fs::read_dir("/sys/class/power_supply") else {
                return true;
            };
            let mut has_battery = false;
            for e in rd.flatten() {
                let kind = std::fs::read_to_string(e.path().join("type")).unwrap_or_default();
                match kind.trim() {
                    "Mains" => {
                        if std::fs::read_to_string(e.path().join("online"))
                            .unwrap_or_default()
                            .trim()
                            == "1"
                        {
                            return true;
                        }
                    }
                    "Battery" => has_battery = true,
                    _ => {}
                }
            }
            !has_battery
        }
    }

    fn scan_paths(cfg: &Config, home: &Path) -> Vec<PathBuf> {
        if cfg.paths.is_empty() {
            vec![home.to_path_buf()]
        } else {
            cfg.paths.iter().map(|p| expand_tilde(p, home)).collect()
        }
    }

    /// What `diskdiet clean --yes` would remove right now, from the CLI.
    fn reclaimable(home: &Path) -> Option<u64> {
        let cfg = Config::load(home).unwrap_or_default();
        let out = Command::new(service::cli_exe().ok()?)
            .args(["scan", "--json"])
            .args(scan_paths(&cfg, home))
            .output()
            .ok()?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        v.get("auto_reclaimable")?.as_u64()
    }

    /// "Below 20 GB in about 3 weeks", from the space history.
    fn trend_text(home: &Path) -> String {
        let below = service::low_space_threshold(home);
        let samples = forecast::recent(&forecast::load(), 30, now_secs());
        match forecast::forecast(&samples, below) {
            Some(f) => match f.days_left {
                Some(d) if d < 1.0 => format!("Below {} now", human_bytes(below)),
                Some(d) => format!(
                    "Below {} in {}",
                    human_bytes(below),
                    forecast::describe_days(d)
                ),
                None => "Free space is steady".into(),
            },
            None => "Trend: needs a few days of history".into(),
        }
    }

    fn ago(t: Instant) -> String {
        match t.elapsed().as_secs() {
            0..=119 => "just now".into(),
            s if s < 7200 => format!("{}m ago", s / 60),
            s => format!("{}h ago", s / 3600),
        }
    }

    /// Ask in a normal dialog. True when the person clicked Clean.
    fn confirm(bytes: Option<u64>) -> bool {
        let what = match bytes {
            Some(b) => format!("about {}", human_bytes(b)),
            None => "everything that's safe".into(),
        };
        let text = format!("Clean up {what}? Disk Diet removes only what's safe to remove automatically: old project folders, caches and Docker leftovers. Nothing you have to pick by hand.");
        #[cfg(target_os = "macos")]
        {
            let script = format!(
                "display dialog \"{text}\" with title \"Disk Diet\" buttons {{\"Cancel\", \"Clean\"}} default button \"Clean\" with icon caution"
            );
            Command::new("osascript")
                .args(["-e", &script])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).contains("Clean"))
                .unwrap_or(false)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Command::new("zenity")
                .args([
                    "--question",
                    "--title=Disk Diet",
                    "--ok-label=Clean",
                    "--text",
                ])
                .arg(&text)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }

    fn open_app() {
        let Some(me) = std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
        else {
            return;
        };
        // Inside "Disk Diet.app/Contents/MacOS/": open the bundle.
        if let Some(bundle) = me
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
        {
            let _ = Command::new("open").arg(bundle).spawn();
        } else if let Some(gui) = me.parent().map(|d| d.join("diskdiet-gui")) {
            let _ = Command::new(gui).spawn();
        }
    }

    impl App {
        pub fn new(send: Send) -> Self {
            App {
                home: dirs::home_dir().unwrap_or_default(),
                send: std::sync::Arc::new(send),
                tray: None,
                items: None,
                reclaimable: None,
                scanned_at: None,
                busy: false,
                level: Level::Ok,
            }
        }

        pub fn build(&mut self) {
            let items = Items {
                free: MenuItem::new("…", false, None),
                trend: MenuItem::new("", false, None),
                reclaim: MenuItem::new("Reclaimable: not scanned yet", false, None),
                clean: MenuItem::new("Clean safe items…", true, None),
                open: MenuItem::new("Open Disk Diet", true, None),
                rescan: MenuItem::new("Rescan", true, None),
                login: CheckMenuItem::new(
                    "Start at login",
                    true,
                    service::menubar::installed(&self.home),
                    None,
                ),
                quit: MenuItem::new("Quit", true, None),
            };
            let menu = Menu::new();
            let _ = menu.append_items(&[
                &items.free,
                &items.trend,
                &items.reclaim,
                &PredefinedMenuItem::separator(),
                &items.clean,
                &items.open,
                &items.rescan,
                &PredefinedMenuItem::separator(),
                &items.login,
                &items.quit,
            ]);
            let b = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Disk Diet");
            #[cfg(target_os = "macos")]
            let b = b.with_icon_templated(normal_icon());
            #[cfg(not(target_os = "macos"))]
            let b = b.with_icon(normal_icon()).with_title("Disk Diet");
            self.tray = b.build().ok();
            self.items = Some(items);
            self.refresh();
            if on_power() {
                self.start_scan();
            }
        }

        fn refresh(&mut self) {
            let (Some(tray), Some(items)) = (&self.tray, &self.items) else {
                return;
            };
            if let Some((total, free)) = disk_space(&self.home) {
                let below = service::low_space_threshold(&self.home);
                let level = if free < below / 2 {
                    Level::Critical
                } else if free < below {
                    Level::Low
                } else {
                    Level::Ok
                };
                // Whole gigabytes are enough at a glance.
                let gb = free as f64 / (1024.0 * 1024.0 * 1024.0);
                let title = if gb >= 10.0 {
                    format!("{gb:.0} GB")
                } else {
                    format!("{gb:.1} GB")
                };
                if cfg!(target_os = "macos") {
                    tray.set_title(Some(title));
                } else {
                    let _ = tray.set_tooltip(Some(format!("Disk Diet · {title} free")));
                }
                if level != self.level {
                    let _ = match level {
                        #[cfg(target_os = "macos")]
                        Level::Ok => tray.set_icon_templated(Some(normal_icon())),
                        #[cfg(not(target_os = "macos"))]
                        Level::Ok => tray.set_icon(Some(normal_icon())),
                        Level::Low => tray.set_icon(Some(ring([245, 158, 11], false))),
                        Level::Critical => tray.set_icon(Some(ring([239, 68, 68], false))),
                    };
                    self.level = level;
                }
                items.free.set_text(format!(
                    "{} free of {}",
                    human_bytes(free),
                    human_bytes(total)
                ));
                items.trend.set_text(trend_text(&self.home));
            }
            items
                .reclaim
                .set_text(match (self.busy, self.reclaimable, self.scanned_at) {
                    (true, _, _) => "Scanning…".to_string(),
                    (_, Some(b), Some(t)) => {
                        format!("Reclaimable: ~{} (scanned {})", human_bytes(b), ago(t))
                    }
                    _ => "Reclaimable: not scanned yet".to_string(),
                });
            items.clean.set_enabled(!self.busy);
            items.rescan.set_enabled(!self.busy);
        }

        fn start_scan(&mut self) {
            if self.busy {
                return;
            }
            self.busy = true;
            let (home, send) = (self.home.clone(), self.send.clone());
            std::thread::spawn(move || {
                let b = reclaimable(&home);
                send(Ev::Scanned(b));
            });
            self.refresh();
        }

        fn start_clean(&mut self) {
            if self.busy || !confirm(self.reclaimable) {
                return;
            }
            let Ok(cli) = service::cli_exe() else {
                let _ = diskdiet::alert::notify(
                    "Disk Diet",
                    "Couldn't find the diskdiet command next to the tray icon.",
                );
                return;
            };
            self.busy = true;
            let (home, send) = (self.home.clone(), self.send.clone());
            std::thread::spawn(move || {
                let cfg = Config::load(&home).unwrap_or_default();
                let _ = Command::new(cli)
                    .args(["clean", "--yes", "--notify"])
                    .args(scan_paths(&cfg, &home))
                    .output();
                send(Ev::Cleaned);
            });
            self.refresh();
        }

        /// Handle one event. Returns false when the app should quit.
        pub fn handle(&mut self, ev: Ev) -> bool {
            match ev {
                Ev::Tick => {
                    forecast::record(Default::default());
                    let due = self.scanned_at.is_none_or(|t| t.elapsed() >= RESCAN);
                    if due && on_power() {
                        self.start_scan();
                    }
                }
                Ev::Scanned(b) => {
                    self.busy = false;
                    // Even a failed scan waits for the next round.
                    self.reclaimable = b.or(self.reclaimable);
                    self.scanned_at = Some(Instant::now());
                }
                Ev::Cleaned => {
                    self.busy = false;
                    self.start_scan();
                }
                Ev::Menu(e) => {
                    let Some(items) = &self.items else {
                        return true;
                    };
                    let id = e.id();
                    if id == items.clean.id() {
                        self.start_clean();
                    } else if id == items.open.id() {
                        open_app();
                    } else if id == items.rescan.id() {
                        self.start_scan();
                    } else if id == items.login.id() {
                        let on = items.login.is_checked();
                        let res = match service::menubar::exe() {
                            Some(exe) if on => service::menubar::install(&self.home, &exe, false),
                            _ => service::menubar::uninstall(&self.home, false),
                        };
                        if res.is_err() {
                            items
                                .login
                                .set_checked(service::menubar::installed(&self.home));
                        }
                    } else if id == items.quit.id() {
                        return false;
                    }
                }
            }
            self.refresh();
            true
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use tray_icon::menu::MenuEvent;
    use winit::application::ApplicationHandler;
    use winit::event::{StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::window::WindowId;

    use crate::core::{App, Ev, TICK};

    struct Handler(App);

    pub fn run() {
        diskdiet::util::augment_path();
        let event_loop = EventLoop::<Ev>::with_user_event()
            .with_activation_policy(ActivationPolicy::Accessory)
            .build()
            .expect("event loop");
        event_loop.set_control_flow(ControlFlow::Wait);
        let proxy = event_loop.create_proxy();
        {
            let p = proxy.clone();
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                let _ = p.send_event(Ev::Menu(e));
            })));
        }
        {
            let p = proxy.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(TICK);
                if p.send_event(Ev::Tick).is_err() {
                    break;
                }
            });
        }
        let p = std::sync::Mutex::new(proxy);
        let mut h = Handler(App::new(Box::new(move |e| {
            let _ = p.lock().unwrap().send_event(e);
        })));
        let _ = event_loop.run_app(&mut h);
    }

    impl ApplicationHandler<Ev> for Handler {
        fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
            if cause == StartCause::Init {
                self.0.build();
            }
        }

        fn resumed(&mut self, _: &ActiveEventLoop) {}

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn user_event(&mut self, el: &ActiveEventLoop, ev: Ev) {
            if !self.0.handle(ev) {
                el.exit();
            }
        }
    }
}

/// Linux: the StatusNotifierItem (KSNI) backend runs its own D-Bus thread,
/// so a plain channel loop is enough. GNOME needs the AppIndicator
/// extension to show tray icons; KDE, Xfce and others show them as is.
#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc;

    use tray_icon::menu::MenuEvent;

    use crate::core::{App, Ev, TICK};

    pub fn run() {
        diskdiet::util::augment_path();
        let (tx, rx) = mpsc::channel::<Ev>();
        {
            let tx = tx.clone();
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                let _ = tx.send(Ev::Menu(e));
            })));
        }
        {
            let tx = tx.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(TICK);
                if tx.send(Ev::Tick).is_err() {
                    break;
                }
            });
        }
        let tx = std::sync::Mutex::new(tx);
        let mut app = App::new(Box::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        }));
        app.build();
        while let Ok(ev) = rx.recv() {
            if !app.handle(ev) {
                break;
            }
        }
    }
}
