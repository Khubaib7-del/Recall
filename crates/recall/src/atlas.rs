//! A small Atlas record: the evidence around one decision, linked by source
//! ID and resolved to exact spans in the packet that the model actually saw.
//!
//! This is the incremental first version. It is not a general graph database.

use crate::fixture::Case;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    GoverningRule,
    LaterException,
    Rename,
    Caller,
    Helper,
    Test,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::GoverningRule => "governing rule",
            Role::LaterException => "later exception",
            Role::Rename => "rename",
            Role::Caller => "caller",
            Role::Helper => "helper",
            Role::Test => "test",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasEntry {
    pub id: String,
    pub role: Role,
    /// Byte span inside the packet text, for evidence the model saw.
    pub span: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AtlasRecord {
    pub entries: Vec<AtlasEntry>,
}

/// One citation after resolution: the ID, its role and the exact text the
/// span covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCitation {
    pub id: String,
    pub role: Role,
    pub span: Option<(usize, usize)>,
    pub text: Option<String>,
}

impl AtlasRecord {
    /// Build from a case. Roles are fixture data; spans are computed against
    /// the model packet so a citation can be checked, not just trusted.
    pub fn build(case: &Case) -> Self {
        let packet = case.model_packet();
        let mut entries = Vec::new();
        for source in &case.sources {
            let role = match source.id {
                "T03" | "T19" => Role::GoverningRule,
                "T68" => Role::LaterException,
                "T42" => Role::Rename,
                "C77" => Role::Caller,
                "S21" | "S34" | "S35" => Role::Helper,
                _ => Role::Test,
            };
            entries.push(AtlasEntry {
                id: source.id.to_string(),
                role,
                span: find_span(&packet, source.text),
            });
        }
        for test in [
            "TEST-ordinary",
            "TEST-spring",
            "TEST-fall",
            "TEST-unaffected",
        ] {
            entries.push(AtlasEntry {
                id: test.to_string(),
                role: Role::Test,
                span: None,
            });
        }
        AtlasRecord { entries }
    }

    /// Resolve citations against the packet. Unknown IDs resolve to nothing;
    /// the caller's validator rejects them separately.
    pub fn resolve(&self, ids: &[String], packet: &str) -> Vec<ResolvedCitation> {
        ids.iter()
            .filter_map(|id| self.entries.iter().find(|entry| &entry.id == id))
            .map(|entry| {
                let text = entry
                    .span
                    .map(|(start, end)| packet[start..end].to_string());
                ResolvedCitation {
                    id: entry.id.clone(),
                    role: entry.role,
                    span: entry.span,
                    text,
                }
            })
            .collect()
    }

    /// Markdown export for a human review of one decision.
    pub fn to_markdown(&self, case_label: &str) -> String {
        let mut out = format!("# Atlas record for case {case_label}\n\n");
        for entry in &self.entries {
            match entry.span {
                Some((start, end)) => out.push_str(&format!(
                    "- `{}` ({}) bytes {}..{}\n",
                    entry.id,
                    entry.role.label(),
                    start,
                    end
                )),
                None => out.push_str(&format!("- `{}` ({})\n", entry.id, entry.role.label())),
            }
        }
        out
    }
}

fn find_span(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    haystack
        .find(needle)
        .map(|start| (start, start + needle.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{case, CaseId};

    #[test]
    fn every_source_resolves_to_its_exact_text() {
        let case = case(CaseId::A);
        let atlas = AtlasRecord::build(&case);
        let packet = case.model_packet();
        for source in &case.sources {
            let resolved = atlas.resolve(&[source.id.to_string()], &packet);
            assert_eq!(resolved.len(), 1);
            assert_eq!(resolved[0].text.as_deref(), Some(source.text));
        }
    }

    #[test]
    fn roles_link_the_decision_chain() {
        let atlas = AtlasRecord::build(&case(CaseId::B));
        let role = |id: &str| atlas.entries.iter().find(|e| e.id == id).map(|e| e.role);
        assert_eq!(role("T68"), Some(Role::LaterException));
        assert_eq!(role("T42"), Some(Role::Rename));
        assert_eq!(role("C77"), Some(Role::Caller));
        assert_eq!(role("T19"), Some(Role::GoverningRule));
    }

    #[test]
    fn unknown_ids_resolve_to_nothing() {
        let atlas = AtlasRecord::build(&case(CaseId::A));
        let packet = case(CaseId::A).model_packet();
        assert!(atlas.resolve(&[String::from("T99")], &packet).is_empty());
    }
}
