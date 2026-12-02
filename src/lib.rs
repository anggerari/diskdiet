//! diskdiet: reclaim storage from dev junk. Shared by the CLI and the desktop app.

pub mod alert;
pub mod apps;
pub mod archive;
pub mod bigfiles;
pub mod config;
pub mod diff;
pub mod docker;
pub mod dupes;
pub mod engine;
pub mod explore;
pub mod extras;
pub mod forecast;
pub mod git;
pub mod gitclean;
pub mod logs;
pub mod mcp;
pub mod notify;
pub mod oldfiles;
pub mod personal;
pub mod report;
pub mod scan;
pub mod service;
pub mod stats;
pub mod system;
pub mod targets;
pub mod toolchains;
pub mod trashcan;
pub mod undo;
pub mod update;
pub mod util;
pub mod vms;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
