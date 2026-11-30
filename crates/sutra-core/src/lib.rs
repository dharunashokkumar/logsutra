//! The parsing engine: masking, Drain, formats, detection and records. Cleaning (D9) and anomaly
//! detection (D10) are still placeholders.

pub mod anomaly;
pub mod clean;
pub mod detect;
pub mod drain;
pub mod format;
pub mod mask;
pub mod record;

pub use record::generic_record;
