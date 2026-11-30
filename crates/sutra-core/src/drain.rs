//! Drain template miner (issue #1, section 7.4). Placeholder until D2: identical masked lines
//! share a cluster and nothing is generalized.

use ahash::AHashMap;

use crate::mask::Token;

#[derive(Debug, Clone, PartialEq)]
pub struct DrainConfig {
    pub depth: usize,
    pub sim_th: f64,
    pub max_children: usize,
}

impl Default for DrainConfig {
    fn default() -> Self {
        Self {
            depth: 4,
            sim_th: 0.4,
            max_children: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Stable id, for example `openssh:T0007`.
    pub template_id: String,
    pub template: String,
    pub template_version: u32,
    /// Original tokens at the `<*>` positions.
    pub params: Vec<String>,
    pub is_new: bool,
}

/// One tree per format.
#[derive(Debug)]
pub struct Drain {
    format: String,
    pub config: DrainConfig,
    clusters: AHashMap<String, u32>,
}

impl Drain {
    pub fn new(format: impl Into<String>, config: DrainConfig) -> Self {
        Self {
            format: format.into(),
            config,
            clusters: AHashMap::new(),
        }
    }

    pub fn insert(&mut self, tokens: &[Token]) -> Match {
        let template = tokens
            .iter()
            .map(|t| t.masked.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let next = self.clusters.len() as u32 + 1;
        let id = *self.clusters.entry(template.clone()).or_insert(next);
        Match {
            template_id: format!("{}:T{id:04}", self.format),
            template,
            template_version: 1,
            params: Vec::new(),
            is_new: id == next,
        }
    }

    pub fn len(&self) -> usize {
        self.clusters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::mask;

    #[test]
    fn ids_are_stable_and_incrementing() {
        let mut d = Drain::new("openssh", DrainConfig::default());
        let a = d.insert(&mask("session opened"));
        let b = d.insert(&mask("session closed"));
        let again = d.insert(&mask("session opened"));
        assert_eq!(a.template_id, "openssh:T0001");
        assert_eq!(b.template_id, "openssh:T0002");
        assert_eq!(again.template_id, a.template_id);
        assert!(a.is_new && b.is_new && !again.is_new);
    }
}
