//! Loki push API in, `Line`s out.

pub mod push;

use std::collections::BTreeMap;

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/logproto.rs"));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub labels: BTreeMap<String, String>,
    /// Nanoseconds since the Unix epoch.
    pub ts: i64,
    pub text: String,
    pub metadata: BTreeMap<String, String>,
    /// Bytes charged to the queue budget; set when the line is accepted.
    pub cost: usize,
}
