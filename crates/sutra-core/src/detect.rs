//! Format detection (issue #1, section 7.2).

use crate::format::Format;

pub const SAMPLE_SIZE: usize = 20;
pub const MIN_MATCH_RATE: f64 = 0.8;

/// The best known format for these lines, if it reaches `MIN_MATCH_RATE`.
pub fn detect<'a, S: AsRef<str>>(formats: &'a [Format], lines: &[S]) -> Option<(&'a Format, f64)> {
    formats
        .iter()
        .map(|f| (f, f.match_rate(lines)))
        .filter(|(_, rate)| *rate >= MIN_MATCH_RATE)
        .max_by(|a, b| a.1.total_cmp(&b.1))
}
