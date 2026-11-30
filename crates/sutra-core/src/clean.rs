//! PII cleaning (issue #1, section 7.6). The detectors land in D9; pseudonyms work already.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CleanMode {
    Off,
    Redact,
    #[default]
    Pseudonymize,
}

/// `HMAC-SHA256(secret, value)` cut to 6 hex digits: the same value always gets the same token.
pub fn pseudonym(secret: &[u8], prefix: &str, value: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(value.as_bytes());
    let digest = mac.finalize().into_bytes();
    format!(
        "{prefix}_{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2]
    )
}

/// Replaces values with fakes of the same shape, so samples can be shown to an LLM: addresses,
/// emails and tokens change, structure and length do not. Placeholder until D7.
pub fn mask_for_llm(secret: &[u8], line: &str) -> String {
    let _ = secret;
    "x".repeat(line.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_value_same_token() {
        let a = pseudonym(b"k", "ip", "203.0.113.9");
        assert_eq!(a, pseudonym(b"k", "ip", "203.0.113.9"));
        assert_ne!(a, pseudonym(b"k", "ip", "203.0.113.10"));
        assert_ne!(a, pseudonym(b"other", "ip", "203.0.113.9"));
        assert_eq!(a.len(), "ip_".len() + 6);
    }
}
