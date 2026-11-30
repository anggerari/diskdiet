//! Disk Diet menu bar icon (macOS): free space at a glance, plus a few
//! actions. A separate small program so it stays light while it runs all day.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The Disk Diet menu bar icon is only available on macOS.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
    use winit::application::ApplicationHandler;
    use winit::event::{StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::window::WindowId;

    use diskdiet::config::Config;
    use diskdiet::engine::{self, AutoPolicy, Options};
    use diskdiet::service;
    use diskdiet::util::{disk_space, expand_tilde, human_bytes, parse_size};

    /// Refresh free space this often.
    const TICK: Duration = Duration::from_secs(60);
    /// Rescan in the background at most this often, and only on power.
    const RESCAN: Duration = Duration::from_secs(6 * 3600);

    enum Ev {
        Menu(MenuEvent),
        Tick,
        Scanned(u64),
        Cleaned,
    }

    struct Items {
        free: MenuItem,
        reclaim: MenuItem,
        clean: MenuItem,
        open: MenuItem,
        rescan: MenuItem,
        login: CheckMenuItem,
        quit: MenuItem,
    }

    struct App {
        home: PathBuf,
        proxy: EventLoopProxy<Ev>,
        tray: Option<TrayIcon>,
        items: Option<Items>,
        reclaimable: Option<u64>,
        scanned_at: Option<Instant>,
        busy: bool,
        level: Level,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Level {
        Ok,
        Low,
        Critical,
    }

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
        let mut app = App {
            home: dirs::home_dir().unwrap_or_default(),
            proxy,
            tray: None,
            items: None,
            reclaimable: None,
            scanned_at: None,
            busy: false,
            level: Level::Ok,
        };
        let _ = event_loop.run_app(&mut app);
    }

    /// A ring like the app's logo, drawn in code. Template (black) icons
    /// follow the menu bar's light/dark look; colored ones signal low space.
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

    fn below_threshold(home: &Path) -> u64 {
        service::read(home, "alert")
            .and_then(|j| {
                let i = j.args.iter().position(|a| a == "--below")?;
                parse_size(j.args.get(i + 1)?).ok()
            })
            .unwrap_or(20 * 1024 * 1024 * 1024)
    }

    fn on_power() -> bool {
        Command::new("pmset")
            .args(["-g", "batt"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("'AC Power'"))
            .unwrap_or(true)
    }

    fn scan_paths(cfg: &Config, home: &Path) -> Vec<PathBuf> {
        if cfg.paths.is_empty() {
            vec![home.to_path_buf()]
        } else {
            cfg.paths.iter().map(|p| expand_tilde(p, home)).collect()
        }
    }

    /// What `diskdiet clean --yes` would remove right now.
    fn reclaimable(home: &Path) -> u64 {
        let cfg = Config::load(home).unwrap_or_default();
        let mut opts = Options::from_config(&cfg, home);
        opts.paths = scan_paths(&cfg, home);
        let scan = engine::gather(&opts, &cfg, home, &|_| {});
        scan.items
            .iter()
            .filter(|i| i.auto_selected(AutoPolicy::default()))
            .map(|i| i.size)
            .sum()
    }

    fn ago(t: Instant) -> String {
        match t.elapsed().as_secs() {
            0..=119 => "just now".into(),
            s if s < 7200 => format!("{}m ago", s / 60),
            s => format!("{}h ago", s / 3600),
        }
    }

    /// Ask in a normal macOS dialog. True when the person clicked Clean.
    fn confirm(bytes: Option<u64>) -> bool {
        let what = match bytes {
            Some(b) => format!("about {}", human_bytes(b)),
            None => "everything that's safe".into(),
        };
        let script = format!(
            "display dialog \"Clean up {what}? Disk Diet removes only what's safe to remove automatically: old project folders, caches and Docker leftovers. Nothing you have to pick by hand.\" with title \"Disk Diet\" buttons {{\"Cancel\", \"Clean\"}} default button \"Clean\" with icon caution"
        );
        Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("Clean"))
            .unwrap_or(false)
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
        fn build(&mut self) {
            let items = Items {
                free: MenuItem::new("…", false, None),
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
                &items.reclaim,
                &PredefinedMenuItem::separator(),
                &items.clean,
                &items.open,
                &items.rescan,
                &PredefinedMenuItem::separator(),
                &items.login,
                &items.quit,
            ]);
            self.tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_icon_templated(ring([0, 0, 0], true))
                .with_tooltip("Disk Diet")
                .build()
                .ok();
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
                let below = below_threshold(&self.home);
                let level = if free < below / 2 {
                    Level::Critical
                } else if free < below {
                    Level::Low
                } else {
                    Level::Ok
                };
                // Whole gigabytes are enough at a glance.
                let gb = free as f64 / (1024.0 * 1024.0 * 1024.0);
                tray.set_title(Some(if gb >= 10.0 {
                    format!("{gb:.0} GB")
                } else {
                    format!("{gb:.1} GB")
                }));
                if level != self.level {
                    let _ = match level {
                        Level::Ok => tray.set_icon_templated(Some(ring([0, 0, 0], true))),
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
            let (home, proxy) = (self.home.clone(), self.proxy.clone());
            std::thread::spawn(move || {
                let b = reclaimable(&home);
                let _ = proxy.send_event(Ev::Scanned(b));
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
                    "Couldn't find the diskdiet command next to the menu bar icon.",
                );
                return;
            };
            self.busy = true;
            let (home, proxy) = (self.home.clone(), self.proxy.clone());
            std::thread::spawn(move || {
                let cfg = Config::load(&home).unwrap_or_default();
                let _ = Command::new(cli)
                    .args(["clean", "--yes", "--notify"])
                    .args(scan_paths(&cfg, &home))
                    .output();
                let _ = proxy.send_event(Ev::Cleaned);
            });
            self.refresh();
        }
    }

    impl ApplicationHandler<Ev> for App {
        fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
            if cause == StartCause::Init {
                self.build();
            }
        }

        fn resumed(&mut self, _: &ActiveEventLoop) {}

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn user_event(&mut self, el: &ActiveEventLoop, ev: Ev) {
            match ev {
                Ev::Tick => {
                    let due = self.scanned_at.is_none_or(|t| t.elapsed() >= RESCAN);
                    if due && on_power() {
                        self.start_scan();
                    }
                }
                Ev::Scanned(b) => {
                    self.busy = false;
                    self.reclaimable = Some(b);
                    self.scanned_at = Some(Instant::now());
                }
                Ev::Cleaned => {
                    self.busy = false;
                    self.start_scan();
                }
                Ev::Menu(e) => {
                    let Some(items) = &self.items else { return };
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
                        el.exit();
                    }
                }
            }
            self.refresh();
        }
    }
}
