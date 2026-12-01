//! diskdiet: reclaim storage from dev junk. Shared by the CLI and the desktop app.

pub mod alert;
pub mod apps;
pub mod bigfiles;
pub mod config;
pub mod docker;
pub mod dupes;
pub mod engine;
pub mod explore;
pub mod extras;
pub mod forecast;
pub mod git;
pub mod gitclean;
pub mod notify;
pub mod personal;
pub mod report;
pub mod scan;
pub mod service;
pub mod stats;
pub mod system;
pub mod targets;
pub mod trashcan;
pub mod undo;
pub mod update;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
