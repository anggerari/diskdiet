//! A scan written out as Markdown or HTML, to share or keep. Your home
//! folder is always written as `~`; `anonymize` also hides folder names.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use crate::engine::{Category, Item};
use crate::util::human_bytes;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Markdown,
    Html,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "md" | "markdown" => Some(Format::Markdown),
            "html" | "htm" => Some(Format::Html),
            _ => None,
        }
    }
}

pub struct Options {
    pub format: Format,
    pub anonymize: bool,
    /// (total, free) bytes of the home disk.
    pub disk: Option<(u64, u64)>,
    pub host_label: String,
}

/// Replaces folder names with "folder-1", "folder-2", ... consistently.
/// Well-known names (node_modules, Library, ...) and the last part of a
/// path that is an artifact name stay readable.
struct Anon {
    names: HashMap<String, String>,
}

const KEEP: &[&str] = &[
    "~",
    "Library",
    "Caches",
    "Application Support",
    "Developer",
    "Downloads",
    "Desktop",
    "Documents",
    "Pictures",
    "Movies",
    "code",
    "projects",
    "src",
    "Applications",
];

impl Anon {
    fn path(&mut self, s: &str) -> String {
        s.split('/')
            .map(|part| {
                if part.is_empty()
                    || KEEP.contains(&part)
                    || crate::targets::is_artifact_name(part)
                    || part.starts_with('.')
                {
                    part.to_string()
                } else {
                    let n = self.names.len() + 1;
                    self.names
                        .entry(part.to_string())
                        .or_insert_with(|| format!("folder-{n}"))
                        .clone()
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    fn label(&mut self, s: &str) -> String {
        s.split(' ')
            .map(|w| {
                if w.contains('/') {
                    self.path(w)
                } else {
                    w.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|")
}

const ORDER: &[Category] = &[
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

/// One table row: label, kind, size, age, pre-selected.
type Row = (String, String, u64, String, bool);

pub fn render(items: &[Item], home: &Path, o: &Options) -> String {
    let mut anon = Anon {
        names: HashMap::new(),
    };
    let mut label = |i: &Item| {
        let l = i.label(home);
        if o.anonymize {
            anon.label(&l)
        } else {
            l
        }
    };
    let total: u64 = items.iter().map(|i| i.size).sum();
    let picked: u64 = items
        .iter()
        .filter(|i| i.default_selected())
        .map(|i| i.size)
        .sum();
    let date = crate::util::today();
    let mut sections: Vec<(Category, Vec<Row>)> = Vec::new();
    for &c in ORDER {
        let rows: Vec<_> = items
            .iter()
            .filter(|i| i.category() == c)
            .map(|i| {
                (
                    label(i),
                    i.kind_label(),
                    i.size,
                    i.age_label(),
                    i.default_selected(),
                )
            })
            .collect();
        if !rows.is_empty() {
            sections.push((c, rows));
        }
    }
    let size = |b: u64| {
        if b == 0 {
            "?".to_string()
        } else {
            human_bytes(b)
        }
    };

    let mut s = String::new();
    match o.format {
        Format::Markdown => {
            let _ = writeln!(s, "# Disk Diet report\n");
            let _ = writeln!(
                s,
                "{} · {date} · diskdiet {}\n",
                o.host_label,
                crate::VERSION
            );
            if let Some((t, f)) = o.disk {
                let _ = writeln!(s, "- Disk: {} free of {}", human_bytes(f), human_bytes(t));
            }
            let _ = writeln!(
                s,
                "- Found: {} in {} items",
                human_bytes(total),
                items.len()
            );
            let _ = writeln!(
                s,
                "- Safe to clean (pre-selected): {}\n",
                human_bytes(picked)
            );
            let _ = writeln!(s, "| Category | Size |\n|---|---:|");
            for (c, rows) in &sections {
                let _ = writeln!(
                    s,
                    "| {} | {} |",
                    c.label(),
                    human_bytes(rows.iter().map(|r| r.2).sum())
                );
            }
            for (c, rows) in &sections {
                let _ = writeln!(s, "\n## {}\n", c.label());
                let _ = writeln!(
                    s,
                    "| What | Kind | Size | Age | Pre-selected |\n|---|---|---:|---|:---:|"
                );
                for (l, k, b, a, sel) in rows {
                    let _ = writeln!(
                        s,
                        "| {} | {} | {} | {} | {} |",
                        md_cell(l),
                        md_cell(k),
                        size(*b),
                        a,
                        if *sel { "✓" } else { "" }
                    );
                }
            }
        }
        Format::Html => {
            let _ = write!(
                s,
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
                 <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
                 <title>Disk Diet report</title><style>\
                 :root{{--bg:#fff;--fg:#1f2328;--dim:#656d76;--line:#d0d7de;--accent:#16a34a}}\
                 @media (prefers-color-scheme:dark){{:root{{--bg:#0d1117;--fg:#e6edf3;--dim:#8d96a0;--line:#30363d}}}}\
                 body{{font:14px/1.5 -apple-system,system-ui,sans-serif;background:var(--bg);color:var(--fg);max-width:960px;margin:32px auto;padding:0 16px}}\
                 h1{{margin:0}}.dim{{color:var(--dim)}}table{{border-collapse:collapse;width:100%;margin:8px 0 24px}}\
                 th,td{{text-align:left;padding:6px 8px;border-bottom:1px solid var(--line);vertical-align:top}}\
                 td.n,th.n{{text-align:right;white-space:nowrap}}td.l{{word-break:break-all}}.ok{{color:var(--accent)}}\
                 .cards{{display:flex;gap:12px;flex-wrap:wrap;margin:16px 0}}.card{{border:1px solid var(--line);border-radius:8px;padding:10px 14px}}\
                 .card b{{display:block;font-size:20px}}</style></head><body>"
            );
            let _ = write!(
                s,
                "<h1>Disk Diet report</h1><p class=\"dim\">{} · {date} · diskdiet {}</p><div class=\"cards\">",
                esc(&o.host_label),
                crate::VERSION
            );
            if let Some((t, f)) = o.disk {
                let _ = write!(
                    s,
                    "<div class=\"card\"><span class=\"dim\">Free</span><b>{}</b><span class=\"dim\">of {}</span></div>",
                    human_bytes(f),
                    human_bytes(t)
                );
            }
            let _ = write!(
                s,
                "<div class=\"card\"><span class=\"dim\">Found</span><b>{}</b><span class=\"dim\">{} items</span></div>\
                 <div class=\"card\"><span class=\"dim\">Safe to clean</span><b class=\"ok\">{}</b><span class=\"dim\">pre-selected</span></div></div>",
                human_bytes(total),
                items.len(),
                human_bytes(picked)
            );
            for (c, rows) in &sections {
                let _ = write!(
                    s,
                    "<h2>{} <span class=\"dim\">{}</span></h2><table><tr><th>What</th><th>Kind</th><th class=\"n\">Size</th><th>Age</th><th>Pre-selected</th></tr>",
                    c.label(),
                    human_bytes(rows.iter().map(|r| r.2).sum())
                );
                for (l, k, b, a, sel) in rows {
                    let _ = write!(
                        s,
                        "<tr><td class=\"l\">{}</td><td>{}</td><td class=\"n\">{}</td><td>{}</td><td class=\"ok\">{}</td></tr>",
                        esc(l),
                        esc(k),
                        size(*b),
                        esc(a),
                        if *sel { "✓" } else { "" }
                    );
                }
                s.push_str("</table>");
            }
            s.push_str("<p class=\"dim\">Made with diskdiet. Nothing was deleted to make this report.</p></body></html>");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::What;
    use std::path::PathBuf;

    fn items() -> Vec<Item> {
        vec![Item {
            size: 300 * 1024 * 1024,
            what: What::Artifact {
                path: PathBuf::from("/home/u/code/secret-client/node_modules"),
                kind: "node".into(),
                modified: None,
                git: None,
            },
        }]
    }

    #[test]
    fn markdown_and_html() {
        let home = Path::new("/home/u");
        let o = Options {
            format: Format::Markdown,
            anonymize: false,
            disk: Some((100, 50)),
            host_label: "Mac".into(),
        };
        let md = render(&items(), home, &o);
        assert!(md.contains("~/code/secret-client/node_modules"));
        assert!(!md.contains("/home/u"));
        assert!(md.contains("## Projects"));
        let html = render(
            &items(),
            home,
            &Options {
                format: Format::Html,
                anonymize: true,
                ..o
            },
        );
        assert!(html.starts_with("<!doctype html>"));
        assert!(!html.contains("secret-client"));
        assert!(html.contains("~/code/folder-1/node_modules"));
    }
}
