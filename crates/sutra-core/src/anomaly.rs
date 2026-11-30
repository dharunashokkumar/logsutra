//! Anomaly detection (issue #1, section 7.7). Placeholder until D10: reports nothing.

use sutra_types::{Anomaly, Record};

#[derive(Debug, Default)]
pub struct Detector;

impl Detector {
    pub fn observe(&mut self, _record: &Record) -> Option<Anomaly> {
        None
    }
}
