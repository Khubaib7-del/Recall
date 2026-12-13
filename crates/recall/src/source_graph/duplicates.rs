//! Conservative duplicate-implementation foundation.
//!
//! Functions and methods are fingerprinted from their parsed tokens (comments
//! excluded, since the parser already separates them):
//!
//! - **exact** - the same token sequence: the same code.
//! - **structural** - the same shape with identifiers and literals
//!   normalized: the same algorithm over different names and values.
//! - **unresolved semantic** - the same name and parameter/return signature
//!   but a different body: possibly a reimplementation, possibly an overload.
//!   Syntax cannot decide it, so it stays explicitly unresolved.
//!
//! A similarity result is evidence for a human or a model to inspect. It
//! never authorizes, rejects, replaces or deletes code - the graph records
//! candidates, nothing more.

use super::SourceSpan;
use std::collections::{BTreeMap, BTreeSet};

/// Below this many tokens a function is too small to be a meaningful
/// duplicate (accessors, one-line wrappers, trivial trait defaults).
pub const MIN_TOKENS: usize = 20;

/// Token fingerprints of one function or method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub node: String,
    pub file: String,
    pub name: String,
    /// Normalized parameter types and return type.
    pub signature: String,
    /// Exact token sequence, joined.
    pub exact_key: String,
    /// Token sequence with identifiers and literals normalized, joined.
    pub structural_key: String,
    pub token_count: usize,
    pub span: SourceSpan,
}

/// How two implementations are related.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DuplicateKind {
    /// Identical token sequences.
    ExactDuplicate,
    /// Identical structure with different identifiers or literals.
    StructuralSimilarity,
    /// Same name and signature, different body: semantics undecided.
    UnresolvedSemanticSimilarity,
}

impl DuplicateKind {
    pub fn label(self) -> &'static str {
        match self {
            DuplicateKind::ExactDuplicate => "exact duplicate",
            DuplicateKind::StructuralSimilarity => "structural similarity",
            DuplicateKind::UnresolvedSemanticSimilarity => "unresolved semantic similarity",
        }
    }

    fn order(self) -> u8 {
        match self {
            DuplicateKind::ExactDuplicate => 0,
            DuplicateKind::StructuralSimilarity => 1,
            DuplicateKind::UnresolvedSemanticSimilarity => 2,
        }
    }
}

/// One pair of possibly equivalent implementations with its evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateCandidate {
    pub kind: DuplicateKind,
    /// Node id of the first implementation (lexicographically smaller).
    pub left: String,
    pub right: String,
    pub left_span: SourceSpan,
    pub right_span: SourceSpan,
    /// Tokens the two have in common under the kind's comparison.
    pub shared_tokens: usize,
    /// Measured similarity, 0-1000. For exact duplicates it is 1000; for the
    /// others it is a lexical estimate, never a semantic claim.
    pub similarity_permille: u16,
}

impl DuplicateCandidate {
    /// One readable line.
    pub fn summary(&self) -> String {
        format!(
            "{} ({}/1000) · {} ↔ {}",
            self.kind.label(),
            self.similarity_permille,
            self.left,
            self.right
        )
    }
}

/// Compute candidate pairs from the current fingerprints.
///
/// Fingerprints are visited in node-id order, so the result is deterministic.
/// Each group pairs its first member with the others (a star, not every
/// combination), which keeps the work linear in the group size.
pub(crate) fn candidates(
    fingerprints: &BTreeMap<String, Fingerprint>,
    max_pairs: usize,
) -> Vec<DuplicateCandidate> {
    let mut out: Vec<DuplicateCandidate> = Vec::new();
    if max_pairs == 0 {
        return out;
    }
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

    let mut by_exact: BTreeMap<&str, Vec<&Fingerprint>> = BTreeMap::new();
    for fingerprint in fingerprints.values() {
        by_exact
            .entry(fingerprint.exact_key.as_str())
            .or_default()
            .push(fingerprint);
    }
    for group in by_exact.values() {
        let Some(first) = group.first() else {
            continue;
        };
        for other in &group[1..] {
            if out.len() >= max_pairs {
                return out;
            }
            let pair = ordered_pair(&first.node, &other.node);
            if !seen.insert(pair) {
                continue;
            }
            out.push(candidate(
                DuplicateKind::ExactDuplicate,
                first,
                other,
                first.token_count,
                1000,
            ));
        }
    }

    let mut by_structure: BTreeMap<&str, Vec<&Fingerprint>> = BTreeMap::new();
    for fingerprint in fingerprints.values() {
        by_structure
            .entry(fingerprint.structural_key.as_str())
            .or_default()
            .push(fingerprint);
    }
    for group in by_structure.values() {
        let Some(first) = group.first() else {
            continue;
        };
        for other in &group[1..] {
            if out.len() >= max_pairs {
                return out;
            }
            if first.exact_key == other.exact_key {
                continue;
            }
            let pair = ordered_pair(&first.node, &other.node);
            if !seen.insert(pair) {
                continue;
            }
            let (shared, permille) = positional_similarity(&first.exact_key, &other.exact_key);
            out.push(candidate(
                DuplicateKind::StructuralSimilarity,
                first,
                other,
                shared,
                permille,
            ));
        }
    }

    let mut by_signature: BTreeMap<String, Vec<&Fingerprint>> = BTreeMap::new();
    for fingerprint in fingerprints.values() {
        by_signature
            .entry(format!("{}|{}", fingerprint.name, fingerprint.signature))
            .or_default()
            .push(fingerprint);
    }
    for group in by_signature.values() {
        let Some(first) = group.first() else {
            continue;
        };
        for other in &group[1..] {
            if out.len() >= max_pairs {
                return out;
            }
            if first.structural_key == other.structural_key {
                continue;
            }
            let pair = ordered_pair(&first.node, &other.node);
            if !seen.insert(pair) {
                continue;
            }
            let (shared, permille) = multiset_similarity(&first.exact_key, &other.exact_key);
            out.push(candidate(
                DuplicateKind::UnresolvedSemanticSimilarity,
                first,
                other,
                shared,
                permille,
            ));
        }
    }

    out.sort_by(|a, b| {
        (a.kind.order(), &a.left, &a.right).cmp(&(b.kind.order(), &b.left, &b.right))
    });
    out
}

fn ordered_pair(left: &str, right: &str) -> (String, String) {
    if left <= right {
        (left.to_string(), right.to_string())
    } else {
        (right.to_string(), left.to_string())
    }
}

fn candidate(
    kind: DuplicateKind,
    first: &Fingerprint,
    other: &Fingerprint,
    shared_tokens: usize,
    similarity_permille: u16,
) -> DuplicateCandidate {
    let (left, right, left_span, right_span) = if first.node <= other.node {
        (first, other, first.span, other.span)
    } else {
        (other, first, other.span, first.span)
    };
    DuplicateCandidate {
        kind,
        left: left.node.clone(),
        right: right.node.clone(),
        left_span,
        right_span,
        shared_tokens,
        similarity_permille,
    }
}

fn tokens(key: &str) -> Vec<&str> {
    key.split('\u{1f}').collect()
}

/// Compare two equal-shape token sequences position by position.
fn positional_similarity(left: &str, right: &str) -> (usize, u16) {
    let left = tokens(left);
    let right = tokens(right);
    let length = left.len().max(right.len());
    if length == 0 {
        return (0, 0);
    }
    let equal = left
        .iter()
        .zip(right.iter())
        .filter(|(a, b)| a == b)
        .count();
    (equal, ((equal * 1000) / length) as u16)
}

/// Jaccard similarity over token multisets, in permille.
fn multiset_similarity(left: &str, right: &str) -> (usize, u16) {
    let mut counts: BTreeMap<&str, isize> = BTreeMap::new();
    for token in tokens(left) {
        *counts.entry(token).or_default() += 1;
    }
    for token in tokens(right) {
        *counts.entry(token).or_default() -= 1;
    }
    let shared: isize = counts.values().filter(|count| **count > 0).copied().sum();
    let left_len = tokens(left).len();
    let right_len = tokens(right).len();
    let shared = shared.max(0) as usize;
    let union = left_len + right_len - shared;
    let permille = (shared * 1000).checked_div(union).unwrap_or(0) as u16;
    (shared, permille)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint(
        node: &str,
        name: &str,
        signature: &str,
        exact: &str,
        structure: &str,
    ) -> Fingerprint {
        let token_count = exact.split('\u{1f}').count();
        Fingerprint {
            node: node.to_string(),
            file: String::from("a.rs"),
            name: name.to_string(),
            signature: signature.to_string(),
            exact_key: exact.to_string(),
            structural_key: structure.to_string(),
            token_count,
            span: SourceSpan::new(0, 1, 1, 1),
        }
    }

    fn map(items: Vec<Fingerprint>) -> BTreeMap<String, Fingerprint> {
        items
            .into_iter()
            .map(|fingerprint| (fingerprint.node.clone(), fingerprint))
            .collect()
    }

    #[test]
    fn identical_bodies_are_exact_duplicates() {
        let prints = map(vec![
            fingerprint(
                "a",
                "f",
                "()",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}ID\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}ID\u{1f}}",
            ),
            fingerprint(
                "b",
                "f",
                "()",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}ID\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}ID\u{1f}}",
            ),
        ]);
        let found = candidates(&prints, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, DuplicateKind::ExactDuplicate);
        assert_eq!(found[0].similarity_permille, 1000);
    }

    #[test]
    fn same_shape_different_names_is_structural() {
        let prints = map(vec![
            fingerprint(
                "a",
                "f",
                "()",
                "fn\u{1f}alpha\u{1f}(\u{1f})\u{1f}{\u{1f}1\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}LIT\u{1f}}",
            ),
            fingerprint(
                "b",
                "g",
                "()",
                "fn\u{1f}beta\u{1f}(\u{1f})\u{1f}{\u{1f}2\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}LIT\u{1f}}",
            ),
        ]);
        let found = candidates(&prints, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, DuplicateKind::StructuralSimilarity);
        assert!(found[0].similarity_permille < 1000);
    }

    #[test]
    fn same_signature_different_body_is_unresolved_semantic() {
        let prints = map(vec![
            fingerprint(
                "a",
                "parse",
                "(x)->y",
                "fn\u{1f}ID\u{1f}(\u{1f}ID\u{1f})\u{1f}{\u{1f}ID\u{1f}ID\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f}ID\u{1f})\u{1f}{\u{1f}ID\u{1f}ID\u{1f}}",
            ),
            fingerprint(
                "b",
                "parse",
                "(x)->y",
                "fn\u{1f}ID\u{1f}(\u{1f}ID\u{1f})\u{1f}{\u{1f}ID\u{1f};\u{1f}ID\u{1f}}",
                "fn\u{1f}ID\u{1f}(\u{1f}ID\u{1f})\u{1f}{\u{1f}ID\u{1f};\u{1f}ID\u{1f}}",
            ),
        ]);
        let found = candidates(&prints, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, DuplicateKind::UnresolvedSemanticSimilarity);
    }

    #[test]
    fn unrelated_functions_are_not_paired() {
        let prints = map(vec![
            fingerprint("a", "f", "()", "fn\u{1f}alpha", "fn\u{1f}ID"),
            fingerprint("b", "g", "(x)", "fn\u{1f}beta\u{1f}x", "fn\u{1f}ID\u{1f}ID"),
        ]);
        assert!(candidates(&prints, 10).is_empty());
    }

    #[test]
    fn output_is_bounded_and_deterministic() {
        let mut prints = map(Vec::new());
        for index in 0..10 {
            let key = "fn\u{1f}ID\u{1f}(\u{1f})\u{1f}{\u{1f}ID\u{1f}}";
            let fingerprint = fingerprint(&format!("n{index}"), "f", "()", key, key);
            prints.insert(fingerprint.node.clone(), fingerprint);
        }
        let first = candidates(&prints, 3);
        let second = candidates(&prints, 3);
        assert_eq!(first, second);
        assert_eq!(first.len(), 3);
        assert!(candidates(&prints, 0).is_empty());
    }
}
