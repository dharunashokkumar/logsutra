//! Format detection (issue #1, section 7.2).

use std::cmp::Reverse;

use crate::format::Format;

pub const SAMPLE_SIZE: usize = 20;
pub const MIN_MATCH_RATE: f64 = 0.8;

/// The format matching most of the first `SAMPLE_SIZE` lines, with the share of lines that any
/// format matches; `None` when that share is below `MIN_MATCH_RATE`.
pub fn detect<'a, S: AsRef<str>>(formats: &'a [Format], lines: &[S]) -> Option<(&'a Format, f64)> {
    let lines = &lines[..lines.len().min(SAMPLE_SIZE)];
    let covered = lines
        .iter()
        .filter(|l| match_line(formats, l.as_ref()).is_some())
        .count();
    let rate = covered as f64 / lines.len() as f64;
    if lines.is_empty() || rate < MIN_MATCH_RATE {
        return None;
    }
    let hits = |f: &Format| lines.iter().filter(|l| f.is_match(l.as_ref())).count();
    let dominant = formats.iter().min_by_key(|f| Reverse(hits(f)))?;
    Some((dominant, rate))
}

/// The first format that matches the line.
pub fn match_line<'a>(formats: &'a [Format], line: &str) -> Option<&'a Format> {
    formats.iter().find(|f| f.is_match(line))
}
