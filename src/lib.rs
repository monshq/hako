//! A desktop game library on top of the `wingame` CLI.
//!
//! `library`, `filter`, `process` and `curate` know nothing about the UI; `ui` holds the window and `cli` the
//! commands beside it.

pub mod cli;
pub mod curate;
pub mod filter;
pub mod library;
pub mod process;
pub mod ui;
