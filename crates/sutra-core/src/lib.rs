//! The parsing engine: masking, Drain, formats, detection, cleaning, records and anomalies.

pub mod anomaly;
pub mod clean;
pub mod detect;
pub mod drain;
pub mod format;
pub mod mask;
mod pii;
pub mod record;

pub use record::generic_record;
