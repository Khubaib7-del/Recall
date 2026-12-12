//! Three context arms for the long-context comparison.
//!
//! Every arm draws from the same eligible snapshot and records exactly what
//! it selected: file IDs, bytes and an approximate token count. The full arm
//! gets no privileged information. Rename links are followed by matching
//! symbols, so retrieval can reach a renamed caller from either name.

use crate::snapshot::{FileTag, Snapshot, SourceFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Arm {
    RecentHistory,
    Retrieval,
    FullContext,
}

impl Arm {
    pub const ALL: [Arm; 3] = [Arm::RecentHistory, Arm::Retrieval, Arm::FullContext];

    pub fn label(self) -> &'static str {
        match self {
            Arm::RecentHistory => "recent-history",
            Arm::Retrieval => "retrieval",
            Arm::FullContext => "full-eligible-context",
        }
    }
}

/// What one arm actually gave the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmSelection {
    pub arm: Arm,
    pub file_ids: Vec<String>,
    pub bytes: usize,
    pub approx_tokens: usize,
}

impl ArmSelection {
    fn from_files(arm: Arm, files: &[&SourceFile]) -> Self {
        let bytes = files.iter().map(|file| file.content.len()).sum();
        Self {
            arm,
            file_ids: files.iter().map(|file| file.id.clone()).collect(),
            bytes,
            approx_tokens: bytes / 4,
        }
    }

    /// Render the selected evidence as a packet section.
    pub fn render(&self, snapshot: &Snapshot) -> String {
        let mut out = String::new();
        for id in &self.file_ids {
            if let Some(file) = snapshot.file(id) {
                out.push_str(&format!(
                    "[{}] {} ({})\n{}\n",
                    file.id,
                    file.path,
                    tags_of(file),
                    file.content
                ));
            }
        }
        out
    }
}

fn tags_of(file: &SourceFile) -> String {
    file.tags
        .iter()
        .map(|tag| tag.label())
        .collect::<Vec<_>>()
        .join(", ")
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(|token| token.trim_matches('_').to_lowercase())
        .filter(|token| token.len() >= 3)
        .collect()
}

/// Expand query terms through rename links: if a file carries a symbol that
/// matches a query term, all of that file's symbols become available too.
fn expanded_query(snapshot: &Snapshot, query: &str) -> Vec<String> {
    let mut terms = tokenize(query);
    let mut changed = true;
    while changed {
        changed = false;
        for file in &snapshot.files {
            if file.tags.contains(&FileTag::Rename)
                && file.symbols.iter().any(|symbol| terms.contains(symbol))
            {
                for symbol in &file.symbols {
                    if !terms.contains(symbol) {
                        terms.push(symbol.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    terms
}

/// Okapi BM25 over file contents, k1 = 1.2, b = 0.75.
fn bm25_scores(snapshot: &Snapshot, terms: &[String]) -> Vec<(usize, f64)> {
    let documents: Vec<Vec<String>> = snapshot
        .files
        .iter()
        .map(|file| tokenize(&file.content))
        .collect();
    let count = documents.len() as f64;
    let average_length: f64 = documents.iter().map(Vec::len).sum::<usize>() as f64 / count.max(1.0);
    let mut scores = Vec::new();
    for (index, document) in documents.iter().enumerate() {
        let length = document.len() as f64;
        let mut score = 0.0;
        for term in terms {
            let frequency = document.iter().filter(|token| *token == term).count() as f64;
            if frequency == 0.0 {
                continue;
            }
            let containing = documents
                .iter()
                .filter(|document| document.iter().any(|token| token == term))
                .count() as f64;
            let idf = ((count - containing + 0.5) / (containing + 0.5) + 1.0).ln();
            score += idf * (frequency * 2.2)
                / (frequency + 1.2 * (1.0 - 0.75 + 0.75 * length / average_length.max(1.0)));
        }
        scores.push((index, score));
    }
    scores
}

/// Select evidence for one arm.
///
/// - `recent-history`: the `k` most recent files by chronology;
/// - `retrieval`: BM25 plus symbol neighbors, following rename links;
/// - `full-eligible-context`: every eligible file, no ranking.
pub fn select(arm: Arm, snapshot: &Snapshot, query: &str, k: usize) -> ArmSelection {
    match arm {
        Arm::FullContext => {
            let files: Vec<&SourceFile> = snapshot.files.iter().collect();
            ArmSelection::from_files(arm, &files)
        }
        Arm::RecentHistory => {
            let mut ordered: Vec<&SourceFile> = snapshot.files.iter().collect();
            ordered.sort_by_key(|file| std::cmp::Reverse(file.chronology));
            ordered.truncate(k);
            ArmSelection::from_files(arm, &ordered)
        }
        Arm::Retrieval => {
            let terms = expanded_query(snapshot, query);
            let mut ranked = bm25_scores(snapshot, &terms);
            ranked.sort_by(|left, right| {
                right
                    .1
                    .partial_cmp(&left.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(left.0.cmp(&right.0))
            });
            let mut chosen: Vec<usize> = ranked
                .iter()
                .filter(|(_, score)| *score > 0.0)
                .take(k)
                .map(|(index, _)| *index)
                .collect();
            // Symbol neighbors: files sharing a symbol with any chosen file.
            let mut neighbors: Vec<usize> = Vec::new();
            for index in chosen.clone() {
                let symbols = &snapshot.files[index].symbols;
                for (other_index, other) in snapshot.files.iter().enumerate() {
                    if chosen.contains(&other_index) || neighbors.contains(&other_index) {
                        continue;
                    }
                    if other.symbols.iter().any(|symbol| symbols.contains(symbol)) {
                        neighbors.push(other_index);
                    }
                }
            }
            neighbors.truncate(k);
            chosen.extend(neighbors);
            let mut files: Vec<&SourceFile> =
                chosen.iter().map(|index| &snapshot.files[*index]).collect();
            files.sort_by_key(|file| file.id.clone());
            ArmSelection::from_files(arm, &files)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::synthetic_orion_snapshot;

    const QUERY: &str = "Use our standard day count for the Orion export.";

    #[test]
    fn every_arm_selects_from_the_same_snapshot() {
        let snapshot = synthetic_orion_snapshot();
        for arm in Arm::ALL {
            let selection = select(arm, &snapshot, QUERY, 4);
            assert!(!selection.file_ids.is_empty());
            for id in &selection.file_ids {
                assert!(snapshot.file(id).is_some(), "{id} not in snapshot");
            }
            assert!(selection.bytes > 0);
        }
    }

    #[test]
    fn full_arm_sees_everything_and_is_the_largest() {
        let snapshot = synthetic_orion_snapshot();
        let full = select(Arm::FullContext, &snapshot, QUERY, 4);
        assert_eq!(full.file_ids.len(), snapshot.files.len());
        for arm in [Arm::RecentHistory, Arm::Retrieval] {
            let selection = select(arm, &snapshot, QUERY, 4);
            assert!(selection.bytes <= full.bytes);
        }
    }

    #[test]
    fn recent_history_takes_the_most_recent_files() {
        let snapshot = synthetic_orion_snapshot();
        let selection = select(Arm::RecentHistory, &snapshot, QUERY, 3);
        assert_eq!(selection.file_ids, vec!["S06", "S05", "S07"]);
    }

    #[test]
    fn retrieval_follows_the_rename_to_the_old_caller() {
        let snapshot = synthetic_orion_snapshot();
        let selection = select(Arm::Retrieval, &snapshot, QUERY, 4);
        // S07 links partner_export and orion_export; the old call site is S01.
        assert!(selection.file_ids.contains(&String::from("S07")));
        assert!(selection.file_ids.contains(&String::from("S01")));
    }

    #[test]
    fn retrieval_pulls_symbol_neighbors() {
        let snapshot = synthetic_orion_snapshot();
        let selection = select(Arm::Retrieval, &snapshot, QUERY, 2);
        for id in &selection.file_ids {
            let file = snapshot.file(id).unwrap();
            assert!(
                !file.tags.contains(&FileTag::Unrelated),
                "{id} is unrelated"
            );
        }
    }
}
