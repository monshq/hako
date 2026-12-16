//! A desktop game library on top of the `wingame` CLI.
//!
//! `library`, `filter`, `process` and `curate` know nothing about the UI; `ui` holds the window and `cli` the
//! commands beside it.

pub mod cli;
pub mod curate;
pub mod desktop;
pub mod filter;
pub mod launch;
pub mod library;
pub mod playtime;
pub mod process;
pub mod settings;
pub mod ui;
