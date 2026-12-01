//! `diskdiet watch`: free space live, and which folders are growing.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table};
use ratatui::Frame;

use diskdiet::explore;
use diskdiet::util::{disk_space, human_bytes};

const TICK: Duration = Duration::from_secs(2);
const REMEASURE: Duration = Duration::from_secs(30);
/// How many of the biggest folders are re-measured.
const TOP: usize = 15;

struct Folder {
    name: String,
    path: PathBuf,
    start: u64,
    now: u64,
}

struct State {
    root: PathBuf,
    started: Instant,
    /// (when, free bytes), last few minutes.
    free: Vec<(Instant, u64)>,
    total: u64,
    folders: Vec<Folder>,
    measuring: bool,
    last_measure: Instant,
}

impl State {
    /// Bytes per minute, negative when space is being used up.
    fn rate(&self) -> Option<f64> {
        let (t0, f0) = *self.free.first()?;
        let (t1, f1) = *self.free.last()?;
        let secs = t1.duration_since(t0).as_secs_f64();
        (secs >= 4.0).then(|| (f1 as f64 - f0 as f64) / secs * 60.0)
    }
}

fn signed(b: i64) -> String {
    match b {
        0 => "0".into(),
        b if b > 0 => format!("+{}", human_bytes(b as u64)),
        b => format!("−{}", human_bytes(b.unsigned_abs())),
    }
}

pub fn run(root: &Path) -> io::Result<()> {
    let (tx, rx) = mpsc::channel::<Vec<(PathBuf, String, u64)>>();
    let measure_all = |dir: PathBuf, tx: mpsc::Sender<_>| {
        std::thread::spawn(move || {
            let v = explore::children(&dir)
                .into_iter()
                .filter(|e| e.is_dir)
                .take(TOP)
                .map(|e| (e.path, e.name, e.size))
                .collect();
            let _ = tx.send(v);
        });
    };
    measure_all(root.to_path_buf(), tx.clone());

    let mut st = State {
        root: root.to_path_buf(),
        started: Instant::now(),
        free: Vec::new(),
        total: 0,
        folders: Vec::new(),
        measuring: true,
        last_measure: Instant::now(),
    };
    let mut terminal = ratatui::init();
    let res = (|| -> io::Result<()> {
        let mut next = Instant::now();
        loop {
            if Instant::now() >= next {
                if let Some((total, free)) = disk_space(&st.root) {
                    st.total = total;
                    st.free.push((Instant::now(), free));
                    let cutoff = Instant::now() - Duration::from_secs(300);
                    st.free.retain(|(t, _)| *t >= cutoff);
                }
                next = Instant::now() + TICK;
            }
            while let Ok(v) = rx.try_recv() {
                st.measuring = false;
                st.last_measure = Instant::now();
                if st.folders.is_empty() {
                    st.folders = v
                        .into_iter()
                        .map(|(path, name, size)| Folder {
                            name,
                            path,
                            start: size,
                            now: size,
                        })
                        .collect();
                } else {
                    for (path, _, size) in v {
                        if let Some(f) = st.folders.iter_mut().find(|f| f.path == path) {
                            f.now = size;
                        }
                    }
                }
            }
            if !st.measuring && !st.folders.is_empty() && st.last_measure.elapsed() >= REMEASURE {
                st.measuring = true;
                let paths: Vec<(PathBuf, String)> = st
                    .folders
                    .iter()
                    .map(|f| (f.path.clone(), f.name.clone()))
                    .collect();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    use rayon::prelude::*;
                    let v = paths
                        .into_par_iter()
                        .map(|(p, n)| {
                            let s = diskdiet::util::dir_size(&p);
                            (p, n, s)
                        })
                        .collect();
                    let _ = tx.send(v);
                });
            }
            terminal.draw(|f| draw(f, &st))?;
            if event::poll(Duration::from_millis(250))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press
                        && matches!(k.code, KeyCode::Char('q') | KeyCode::Esc)
                    {
                        return Ok(());
                    }
                }
            }
        }
    })();
    ratatui::restore();
    res
}

fn draw(f: &mut Frame, st: &State) {
    let [top, gauge, table, help] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(f.area());

    let free = st.free.last().map(|x| x.1).unwrap_or(0);
    let rate = st.rate();
    let rate_text = match rate {
        None => "measuring…".to_string(),
        Some(r) if r.abs() < 1024.0 * 1024.0 => "steady".to_string(),
        Some(r) => format!("{} per minute", signed(r as i64)),
    };
    let rate_color = match rate {
        Some(r) if r < -(10.0 * 1024.0 * 1024.0) => Color::Red,
        Some(r) if r > 1024.0 * 1024.0 => Color::Green,
        _ => Color::Gray,
    };
    let since = st.started.elapsed().as_secs();
    let head = Paragraph::new(vec![
        Line::from(vec![
            Span::styled("Free ", Style::default().fg(Color::Gray)),
            Span::styled(
                human_bytes(free),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" of {}   ", human_bytes(st.total))),
            Span::styled(rate_text, Style::default().fg(rate_color)),
        ]),
        Line::from(Span::styled(
            format!(
                "Watching {} for {}m {}s",
                st.root.display(),
                since / 60,
                since % 60
            ),
            Style::default().fg(Color::DarkGray),
        )),
    ])
    .block(
        Block::default()
            .borders(Borders::NONE)
            .title(" diskdiet watch (beta) "),
    );
    f.render_widget(head, top);

    let used = st.total.saturating_sub(free);
    let ratio = if st.total > 0 {
        used as f64 / st.total as f64
    } else {
        0.0
    };
    let color = if ratio > 0.95 {
        Color::Red
    } else if ratio > 0.85 {
        Color::Yellow
    } else {
        Color::Green
    };
    f.render_widget(
        Gauge::default()
            .block(Block::default().borders(Borders::ALL).title(" Disk "))
            .gauge_style(Style::default().fg(color))
            .ratio(ratio.clamp(0.0, 1.0))
            .label(format!("{:.0}% used", ratio * 100.0)),
        gauge,
    );

    let mut rows: Vec<&Folder> = st.folders.iter().collect();
    rows.sort_by_key(|r| std::cmp::Reverse((r.now as i64 - r.start as i64, r.now)));
    let body: Vec<Row> = rows
        .iter()
        .map(|r| {
            let d = r.now as i64 - r.start as i64;
            let c = if d > 0 {
                Color::Yellow
            } else if d < 0 {
                Color::Green
            } else {
                Color::DarkGray
            };
            Row::new(vec![
                Cell::from(r.name.clone()),
                Cell::from(human_bytes(r.now)),
                Cell::from(signed(d)).style(Style::default().fg(c)),
            ])
        })
        .collect();
    let title = if st.folders.is_empty() {
        " Biggest folders (measuring…) ".to_string()
    } else if st.measuring {
        " Biggest folders (updating…) ".to_string()
    } else {
        " Biggest folders · change since you started watching ".to_string()
    };
    f.render_widget(
        Table::new(
            body,
            [
                Constraint::Min(20),
                Constraint::Length(12),
                Constraint::Length(12),
            ],
        )
        .header(
            Row::new(vec!["Folder", "Size", "Change"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .block(Block::default().borders(Borders::ALL).title(title)),
        table,
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            "q quit · free space every 2s · folders every 30s",
            Style::default().fg(Color::DarkGray),
        )),
        help,
    );
}
