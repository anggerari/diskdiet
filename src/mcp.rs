//! `diskdiet mcp`: a Model Context Protocol server over stdio (JSON-RPC 2.0,
//! one message per line), so an AI assistant can look at your disk and clean
//! the safe part of it.
//!
//! `clean` only takes item ids from this session's last `scan`, only items
//! that are selected by default, only ones that can go to the Trash, always
//! uses the Trash, and is a dry run unless `dry_run` is false.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::config::Config;
use crate::engine::{self, AutoPolicy, DeleteOptions, Item, Options, What};
use crate::extras::Action;
use crate::util::{free_space, now_secs, parse_duration, parse_size};

pub const PROTOCOL: &str = "2025-06-18";

struct Server {
    home: PathBuf,
    /// The last scan; ids are indexes into it. Emptied after a real clean.
    items: Vec<Item>,
}

/// Serve requests from `input` until it closes.
pub fn serve(home: &Path, input: impl BufRead, mut out: impl Write) -> Result<()> {
    let mut s = Server {
        home: home.to_path_buf(),
        items: Vec::new(),
    };
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => s.handle(&msg),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

impl Server {
    fn handle(&mut self, msg: &Value) -> Option<Value> {
        let method = msg.get("method").and_then(Value::as_str);
        // Notifications (no id) get no reply.
        let id = msg.get("id").cloned()?;
        let Some(method) = method else {
            return Some(error(id, -32600, "invalid request"));
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "diskdiet", "version": crate::VERSION},
                    "instructions": "Call scan first. clean takes ids from the last scan, only items with default_selected true, always moves them to the Trash, and is a dry run unless dry_run is false. Ask the user before a real clean."
                }),
            ),
            "ping" => ok(id, json!({})),
            "tools/list" => ok(id, json!({"tools": tools()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let res = match name {
                    "scan" => self.scan(&args),
                    "stats" => Ok(serde_json::to_value(crate::stats::load()).unwrap_or_default()),
                    "forecast" => Ok(self.forecast()),
                    "diff" => Ok(diff(&args)),
                    "clean" => self.clean(&args),
                    _ => return Some(error(id, -32602, &format!("unknown tool: {name}"))),
                };
                ok(
                    id,
                    match res {
                        Ok(v) => json!({
                            "content": [{"type": "text", "text": v.to_string()}],
                            "structuredContent": v,
                            "isError": false
                        }),
                        Err(e) => json!({
                            "content": [{"type": "text", "text": format!("{e:#}")}],
                            "isError": true
                        }),
                    },
                )
            }
            _ => error(id, -32601, &format!("method not found: {method}")),
        })
    }

    fn scan(&mut self, args: &Value) -> Result<Value> {
        let cfg = Config::load(&self.home)?;
        let opts = options(args, &cfg, &self.home)?;
        let scan = engine::gather(&opts, &cfg, &self.home, &|_| {});
        crate::diff::save(&scan.folders);
        self.items = scan.items;
        let smart = cfg.smart_caches.unwrap_or(true);
        let items: Vec<Value> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                let mut v = serde_json::to_value(it.to_json(&self.home, smart)).unwrap_or_default();
                v["id"] = json!(i.to_string());
                v["trashable"] = json!(trashable(it));
                v
            })
            .collect();
        Ok(json!({
            "free_space": free_space(&self.home),
            "reclaimable": self.items.iter().map(|i| i.size).sum::<u64>(),
            "auto_reclaimable": self.items.iter().filter(|i| i.auto_selected(AutoPolicy::default())).map(|i| i.size).sum::<u64>(),
            "warnings": scan.warnings,
            "items": items,
        }))
    }

    fn forecast(&self) -> Value {
        let below = crate::service::low_space_threshold(&self.home);
        let samples = crate::forecast::load();
        let recent = crate::forecast::recent(&samples, 30, now_secs());
        let f = crate::forecast::forecast(&recent, below);
        json!({
            "free_space": free_space(&self.home),
            "threshold": below,
            "per_day": f.as_ref().map(|f| f.per_day),
            "days_left": f.as_ref().and_then(|f| f.days_left),
        })
    }

    fn clean(&mut self, args: &Value) -> Result<Value> {
        if self.items.is_empty() {
            bail!("run scan first: clean takes item ids from the last scan");
        }
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
        let ids: Vec<String> = args
            .get("ids")
            .and_then(Value::as_array)
            .context("ids: a list of item ids from scan")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string())
            })
            .collect();
        let mut chosen: Vec<&Item> = Vec::new();
        let mut refused = Vec::new();
        for id in &ids {
            let item = id.parse::<usize>().ok().and_then(|i| self.items.get(i));
            let why = match item {
                None => Some("no such item in the last scan"),
                Some(i) if !i.default_selected() => {
                    Some("not selected by default; only a person may pick it")
                }
                Some(i) if !trashable(i) => Some("can't go to the Trash"),
                Some(_) => None,
            };
            match (item, why) {
                (Some(i), None) => chosen.push(i),
                (_, why) => refused.push(json!({"id": id, "reason": why})),
            }
        }
        let labels: Vec<String> = chosen.iter().map(|i| i.label(&self.home)).collect();
        let size: u64 = chosen.iter().map(|i| i.size).sum();
        if dry_run || chosen.is_empty() {
            return Ok(json!({
                "dry_run": dry_run,
                "would_clean": labels,
                "size": size,
                "refused": refused,
            }));
        }
        let out = engine::delete(
            &chosen,
            &self.home,
            DeleteOptions {
                trash: true,
                smart_caches: false,
            },
            &|_, _| {},
        );
        let _ = crate::stats::record(out.freed, out.trashed, out.removed as u64, "mcp");
        let _ = crate::undo::record(out.undo, "mcp");
        // Ids are spent: scan again before the next clean.
        self.items.clear();
        Ok(json!({
            "dry_run": false,
            "cleaned": labels,
            "trashed": out.trashed,
            "freed": out.freed,
            "errors": out.errors,
            "refused": refused,
        }))
    }
}

/// Can this item be moved to the Trash (rather than deleted or pruned)?
fn trashable(i: &Item) -> bool {
    match &i.what {
        What::Docker(_) => false,
        What::Cache { def, .. } => def.name != "Trash",
        What::Extra(e) => matches!(
            e.action,
            Action::Remove(_) | Action::Contents(_) | Action::Trash(_)
        ),
        What::Artifact { .. } | What::Big { .. } => true,
    }
}

fn flag(args: &Value, k: &str) -> bool {
    args.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// The CLI's scan filters, as tool arguments.
fn options(args: &Value, cfg: &Config, home: &Path) -> Result<Options> {
    let mut o = Options::from_config(cfg, home);
    if let Some(p) = args.get("paths").and_then(Value::as_array) {
        o.paths = p
            .iter()
            .filter_map(Value::as_str)
            .map(|s| crate::util::expand_tilde(s, home))
            .collect();
    }
    for p in &o.paths {
        if !p.exists() {
            bail!("path not found: {}", p.display());
        }
    }
    if let Some(s) = args.get("older_than").and_then(Value::as_str) {
        o.older_than = Some(parse_duration(s).map_err(anyhow::Error::msg)?);
    }
    if let Some(s) = args.get("min_size").and_then(Value::as_str) {
        o.min_size = parse_size(s).map_err(anyhow::Error::msg)?;
    }
    // Without folders (none given, none in the config) skip projects.
    o.projects = !flag(args, "no_projects") && !o.paths.is_empty();
    o.caches = !flag(args, "no_caches");
    o.docker = !flag(args, "no_docker");
    o.git = !flag(args, "no_git");
    o.ai_models = !flag(args, "no_ai");
    o.ai_tools = !flag(args, "no_ai_tools");
    o.big = flag(args, "big");
    o.apps = flag(args, "apps");
    o.dupes = flag(args, "dupes");
    o.personal = flag(args, "personal");
    o.vms = flag(args, "vms");
    o.installers = flag(args, "installers") || cfg.installers;
    o.screenshots = flag(args, "screenshots") || cfg.screenshots;
    Ok(o)
}

fn diff(args: &Value) -> Value {
    let days = args.get("since_days").and_then(Value::as_u64).unwrap_or(7);
    let snaps = crate::diff::load();
    match crate::diff::pick(&snaps, days) {
        Some((from, to)) => json!({
            "from": from.at,
            "to": to.at,
            "folders": crate::diff::diff(from, to),
        }),
        None => {
            json!({"from": null, "to": null, "folders": [], "note": "needs at least two scans on different days"})
        }
    }
}

fn tools() -> Value {
    let b = |d: &str| json!({"type": "boolean", "description": d});
    json!([
        {
            "name": "scan",
            "description": "Look for what can be cleaned (read-only). Returns items with ids for clean. Without paths (and none in the config) project folders are skipped.",
            "inputSchema": {"type": "object", "properties": {
                "paths": {"type": "array", "items": {"type": "string"}, "description": "Folders to search for project build output"},
                "older_than": {"type": "string", "description": "Only projects untouched this long, e.g. 30d"},
                "min_size": {"type": "string", "description": "Ignore smaller items, e.g. 50MB"},
                "no_projects": b("Skip project folders"),
                "no_caches": b("Skip global caches"),
                "no_docker": b("Skip Docker"),
                "no_git": b("Don't check git status"),
                "no_ai": b("Skip AI models"),
                "no_ai_tools": b("Skip AI coding tools"),
                "big": b("Also big files"),
                "apps": b("Also unused apps (macOS)"),
                "dupes": b("Also duplicate files"),
                "personal": b("Also backups, Mail, Messages (macOS)"),
                "vms": b("Also virtual machines"),
                "installers": b("Also installers in Downloads (macOS may ask for permission)"),
                "screenshots": b("Also old screenshots (macOS may ask for permission)")
            }}
        },
        {
            "name": "clean",
            "description": "Move items from the last scan to the Trash. Only items with default_selected true and trashable true. Dry run unless dry_run is false.",
            "inputSchema": {"type": "object", "required": ["ids"], "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "dry_run": {"type": "boolean", "default": true}
            }}
        },
        {"name": "stats", "description": "Space freed with diskdiet so far.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "forecast", "description": "Free space, how fast it shrinks, and days until it is low.", "inputSchema": {"type": "object", "properties": {}}},
        {
            "name": "diff",
            "description": "Folders that grew or shrank between two scans.",
            "inputSchema": {"type": "object", "properties": {
                "since_days": {"type": "integer", "default": 7}
            }}
        }
    ])
}
