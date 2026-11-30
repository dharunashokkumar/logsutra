//! The parsing engine. Phase 0 placeholders: every module has its final public shape and safe
//! behavior, and the issues named in each file replace the bodies.

pub mod anomaly;
pub mod clean;
pub mod detect;
pub mod drain;
pub mod format;
pub mod mask;
pub mod record;

pub use record::generic_record;
