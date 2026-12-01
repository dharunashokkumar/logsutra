//! The parsing engine: masking, Drain, formats, detection, cleaning and records. Anomaly detection
//! (D10) is still a placeholder.

pub mod anomaly;
pub mod clean;
pub mod detect;
pub mod drain;
pub mod format;
pub mod mask;
mod pii;
pub mod record;

pub use record::generic_record;
