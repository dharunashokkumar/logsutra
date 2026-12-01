//! Drain template miner (issue #1, section 7.4): one tree per format, clusters numbered in order
//! of appearance and never removed, so an id stays valid for good.

use std::{collections::hash_map::Entry, ops::Range};

use ahash::AHashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mask::{SLOT, Token};

/// Raise on every change to `Snapshot`, or to masking that changes templates.
/// 2: cleaned values are slots. Trees of version 1 may hold names as literal text.
const SNAPSHOT_VERSION: u64 = 2;

/// Larger lines become no template, so the cluster cap also caps memory.
const MAX_TOKENS: usize = 256;
const MAX_TEMPLATE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct DrainConfig {
    pub depth: usize,
    pub sim_th: f64,
    pub max_children: usize,
    /// Log lines are attacker-controlled. Past this many templates, lines that match none get
    /// the catch-all `T0000`.
    pub max_clusters: usize,
}

impl Default for DrainConfig {
    fn default() -> Self {
        Self {
            depth: 4,
            sim_th: 0.4,
            max_children: 100,
            max_clusters: 10_000,
        }
    }
}

impl DrainConfig {
    /// How many leading tokens select the leaf.
    fn layers(&self) -> usize {
        self.depth.saturating_sub(2)
    }
}

/// Why a snapshot was discarded. The caller starts with an empty tree.
#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error("snapshot version {0} is not {SNAPSHOT_VERSION}")]
    Version(u64),
    #[error("malformed snapshot: {0}")]
    Shape(String),
    #[error("snapshot belongs to another format or configuration")]
    Mismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Stable id, for example `openssh:T0007`.
    pub template_id: String,
    pub template: String,
    /// Goes up whenever `template` changes.
    pub template_version: u32,
    /// The original text at each `<*>` of `template`, in order.
    pub params: Vec<String>,
    /// Where each of `params` stands in the content.
    pub params_at: Vec<Range<usize>>,
    pub is_new: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cluster {
    tokens: Vec<String>,
    version: u32,
    /// Branches from the length layer to the leaf. Kept because `tokens` may generalize later.
    path: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u64,
    format: String,
    layers: usize,
    /// In id order, starting at 1.
    clusters: Vec<Cluster>,
}

#[derive(Debug, Default)]
struct Node {
    children: AHashMap<String, Node>,
    /// Indexes into `Drain::clusters`; only leaves have any.
    clusters: Vec<usize>,
}

/// One tree per format.
#[derive(Debug)]
pub struct Drain {
    format: String,
    pub config: DrainConfig,
    clusters: Vec<Cluster>,
    roots: AHashMap<usize, Node>,
}

impl Drain {
    pub fn new(format: impl Into<String>, config: DrainConfig) -> Self {
        Self {
            format: format.into(),
            config,
            clusters: Vec::new(),
            roots: AHashMap::new(),
        }
    }

    pub fn insert(&mut self, tokens: &[Token]) -> Match {
        if tokens.len() > MAX_TOKENS {
            return self.catch_all(tokens);
        }
        if let Some(index) = self.search(tokens) {
            self.generalize(index, tokens);
            return self.matched(index, tokens, false);
        }
        let bytes: usize = tokens.iter().map(|t| t.shape.len() + 1).sum();
        if self.clusters.len() >= self.config.max_clusters || bytes > MAX_TEMPLATE_BYTES {
            return self.catch_all(tokens);
        }
        let index = self.add(tokens);
        self.matched(index, tokens, true)
    }

    pub fn len(&self) -> usize {
        self.clusters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }

    pub fn snapshot(&self) -> Value {
        let snapshot = Snapshot {
            version: SNAPSHOT_VERSION,
            format: self.format.clone(),
            layers: self.config.layers(),
            clusters: self.clusters.clone(),
        };
        serde_json::to_value(snapshot).expect("a snapshot is plain strings and numbers")
    }

    /// A tree that continues exactly where the snapshotted one stopped.
    pub fn restore(
        format: impl Into<String>,
        config: DrainConfig,
        snapshot: Value,
    ) -> Result<Self, RestoreError> {
        // Checked first: another version may have another shape.
        match snapshot["version"].as_u64() {
            Some(SNAPSHOT_VERSION) => {}
            Some(other) => return Err(RestoreError::Version(other)),
            None => return Err(RestoreError::Shape("no version".to_owned())),
        }
        let snapshot: Snapshot =
            serde_json::from_value(snapshot).map_err(|e| RestoreError::Shape(e.to_string()))?;
        let mut drain = Self::new(format, config);
        let layers = drain.config.layers();
        if snapshot.format != drain.format
            || snapshot.layers != layers
            || snapshot.clusters.len() > drain.config.max_clusters
        {
            return Err(RestoreError::Mismatch);
        }
        for cluster in snapshot.clusters {
            if cluster.path.len() != layers.min(cluster.tokens.len()) {
                return Err(RestoreError::Shape("path length".to_owned()));
            }
            drain.push(cluster);
        }
        Ok(drain)
    }

    fn search(&self, tokens: &[Token]) -> Option<usize> {
        let mut node = self.roots.get(&tokens.len())?;
        for token in tokens.iter().take(self.config.layers()) {
            node = match is_variable(&token.shape) {
                true => None,
                false => node.children.get(&token.shape),
            }
            .or_else(|| node.children.get(SLOT))?;
        }
        let mut best: Option<(usize, usize, usize)> = None;
        for &index in &node.clusters {
            let (mut same, mut slots, mut equal) = (0, 0, true);
            for (have, token) in self.clusters[index].tokens.iter().zip(tokens) {
                if have == SLOT {
                    slots += 1;
                    equal &= token.shape == SLOT;
                } else if *have == token.shape {
                    same += 1;
                } else {
                    equal = false;
                }
            }
            if equal {
                return Some(index);
            }
            // Ties go to the older cluster.
            if best.is_none_or(|(_, s, w)| (same, slots) > (s, w)) {
                best = Some((index, same, slots));
            }
        }
        let (index, same, _) = best?;
        (same as f64 / tokens.len() as f64 >= self.config.sim_th).then_some(index)
    }

    fn generalize(&mut self, index: usize, tokens: &[Token]) {
        let cluster = &mut self.clusters[index];
        let mut changed = false;
        for (have, token) in cluster.tokens.iter_mut().zip(tokens) {
            if have != SLOT && *have != token.shape {
                *have = SLOT.to_owned();
                changed = true;
            }
        }
        cluster.version += u32::from(changed);
    }

    fn add(&mut self, tokens: &[Token]) -> usize {
        // One child is reserved for the `<*>` branch.
        let room = self.config.max_children.saturating_sub(1);
        let mut path = Vec::new();
        let mut node = self.roots.get(&tokens.len());
        for token in tokens.iter().take(self.config.layers()) {
            let children = node.map(|n| &n.children);
            let literals = children.map_or(0, |c| c.len() - usize::from(c.contains_key(SLOT)));
            let known = children.is_some_and(|c| c.contains_key(&token.shape));
            let key = match !is_variable(&token.shape) && (known || literals < room) {
                true => token.shape.as_str(),
                false => SLOT,
            };
            path.push(key.to_owned());
            node = children.and_then(|c| c.get(key));
        }
        self.push(Cluster {
            tokens: tokens.iter().map(|t| t.shape.clone()).collect(),
            version: 1,
            path,
        })
    }

    fn push(&mut self, cluster: Cluster) -> usize {
        let index = self.clusters.len();
        let mut node = self.roots.entry(cluster.tokens.len()).or_default();
        for key in &cluster.path {
            node = match node.children.entry(key.clone()) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(Node::default()),
            };
        }
        node.clusters.push(index);
        self.clusters.push(cluster);
        index
    }

    fn matched(&self, index: usize, tokens: &[Token], is_new: bool) -> Match {
        let cluster = &self.clusters[index];
        let (mut params, mut params_at) = (Vec::new(), Vec::new());
        for (have, token) in cluster.tokens.iter().zip(tokens) {
            if have == SLOT {
                params.push(token.original.clone());
                params_at.push(token.at.clone());
            } else {
                params.extend_from_slice(&token.slots);
                params_at.extend_from_slice(&token.slots_at);
            }
        }
        Match {
            template_id: self.id(index + 1),
            template: cluster.tokens.join(" "),
            template_version: cluster.version,
            params,
            params_at,
            is_new,
        }
    }

    fn catch_all(&self, tokens: &[Token]) -> Match {
        let line: Vec<_> = tokens.iter().map(|t| t.original.as_str()).collect();
        Match {
            template_id: self.id(0),
            template: SLOT.to_owned(),
            template_version: 1,
            params: vec![line.join(" ")],
            params_at: match tokens {
                [first, .., last] => std::iter::once(first.at.start..last.at.end).collect(),
                _ => tokens.iter().map(|t| t.at.clone()).collect(),
            },
            is_new: false,
        }
    }

    fn id(&self, number: usize) -> String {
        format!("{}:T{number:04}", self.format)
    }
}

/// Tokens with digits or slots differ from line to line, so they share one branch.
fn is_variable(shape: &str) -> bool {
    shape.contains(SLOT) || shape.bytes().any(|b| b.is_ascii_digit())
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
