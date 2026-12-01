//! Component kit: one file per component.
//!
//! To add one: create `<name>.rs`, then add `mod <name>;` and `pub use <name>::<Name>;` below.
//! Log text is attacker controlled: render it as text (e.g. with `LogLine`), never as HTML.

// The kit is ahead of the pages: some components are first used by V3+ and the S pages.
#![allow(dead_code, unused_imports)]

mod badge;
mod card;
mod code_block;
mod data_table;
mod error_box;
mod grafana_panel;
mod kpi;
mod loaded;
mod loading;
mod log_line;
mod skeleton;
mod sparkline;
mod table;
mod title;

pub use badge::{Badge, Tone};
pub use card::Card;
pub use code_block::CodeBlock;
pub use data_table::{Column, DataTable};
pub use error_box::ErrorBox;
pub use grafana_panel::GrafanaPanel;
pub use kpi::Kpi;
pub use loaded::loaded;
pub use loading::Loading;
pub use log_line::{LogLine, Segment, split_params};
pub use skeleton::Skeleton;
pub use sparkline::{Sparkline, sparkline_points};
pub use table::Table;
pub use title::Title;
