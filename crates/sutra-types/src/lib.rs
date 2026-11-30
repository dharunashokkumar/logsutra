//! The LogSutra contract: every DTO shared by the gateway, AI layer, CLI and web app.
//!
//! Serde only and wasm-safe. Changing a type here is a contract change: it needs a
//! `contract` issue, the matching fixture in `fixtures/api/` and an update to
//! `docs/API.md`, all in one PR (issue #1, section 9).

pub mod ai;
pub mod api;
pub mod format;
pub mod incident;
pub mod record;

pub use ai::*;
pub use api::*;
pub use format::*;
pub use incident::*;
pub use record::*;
