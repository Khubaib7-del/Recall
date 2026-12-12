//! Frozen source snapshots for long-context evidence.
//!
//! A snapshot is an immutable, ordered set of source files with provenance,
//! license and a manifest digest. The synthetic Orion snapshot is labeled
//! `synthetic: true` on every file; a real snapshot is loaded from a pinned
//! manifest and its content is hash-verified, never trusted by path alone.

use crate::sha256::sha256_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileTag {
    Migration,
    CallSite,
    Test,
    SupersedingRule,
    Rename,
    Helper,
    Unrelated,
}

impl FileTag {
    pub fn label(self) -> &'static str {
        match self {
            FileTag::Migration => "migration",
            FileTag::CallSite => "call-site",
            FileTag::Test => "test",
            FileTag::SupersedingRule => "superseding-rule",
            FileTag::Rename => "rename",
            FileTag::Helper => "helper",
            FileTag::Unrelated => "unrelated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub id: String,
    pub path: String,
    pub content: String,
    pub tags: Vec<FileTag>,
    /// Larger means more recent; used by the recent-history arm.
    pub chronology: u32,
    /// Identifiers this file is about; rename links connect old and new names.
    pub symbols: Vec<String>,
    /// True when the content is constructed for the fixture, not real history.
    pub synthetic: bool,
}

impl SourceFile {
    pub fn digest(&self) -> String {
        sha256_hex(format!("{}\n{}", self.path, self.content).as_bytes())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub name: String,
    pub provenance: String,
    pub license: String,
    pub files: Vec<SourceFile>,
}

impl Snapshot {
    /// Stable manifest digest over sorted (path, digest) pairs.
    pub fn manifest_digest(&self) -> String {
        let mut pairs: Vec<(String, String)> = self
            .files
            .iter()
            .map(|file| (file.path.clone(), file.digest()))
            .collect();
        pairs.sort();
        let material: String = pairs
            .iter()
            .map(|(path, digest)| format!("{path} {digest}\n"))
            .collect();
        sha256_hex(material.as_bytes())
    }

    pub fn total_bytes(&self) -> usize {
        self.files.iter().map(|file| file.content.len()).sum()
    }

    /// Rough token estimate for budgeting; never presented as a measurement.
    pub fn approx_tokens(&self) -> usize {
        self.total_bytes() / 4
    }

    pub fn file(&self, id: &str) -> Option<&SourceFile> {
        self.files.iter().find(|file| file.id == id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.files.iter().map(|file| file.id.clone()).collect()
    }

    pub fn all_synthetic(&self) -> bool {
        self.files.iter().all(|file| file.synthetic)
    }

    /// A copy without one file, for a governing-event ablation.
    pub fn without(&self, id: &str) -> Snapshot {
        let mut copy = self.clone();
        copy.files.retain(|file| file.id != id);
        copy
    }
}

fn synthetic_file(
    id: &str,
    path: &str,
    content: &str,
    tags: &[FileTag],
    chronology: u32,
) -> SourceFile {
    SourceFile {
        id: id.to_string(),
        path: path.to_string(),
        content: content.to_string(),
        tags: tags.to_vec(),
        chronology,
        symbols: extract_symbols(content),
        synthetic: true,
    }
}

/// The Orion long-context snapshot.
///
/// **Fully synthetic**: built from the fixture's rules, a rename chain, a
/// migration note, call sites, tests, helpers and labeled unrelated files.
/// It is larger than a short working view on purpose, and it is not real
/// project history.
pub fn synthetic_orion_snapshot() -> Snapshot {
    let files = vec![
        synthetic_file(
            "S01",
            "src/billing/partner_export.ts",
            "// partner export caller (renamed to Orion in 2024)\nexport function partnerExportDays(start: Date, end: Date) {\n  return localDayCount(start, end);\n}\n",
            &[FileTag::CallSite],
            10,
        ),
        synthetic_file(
            "S02",
            "src/billing/contracts.ts",
            "// Default contracts use completed 24-hour periods for day counts.\nexport function contractDays(start: Date, end: Date) {\n  return period24h(start, end);\n}\n",
            &[FileTag::CallSite],
            8,
        ),
        synthetic_file(
            "S03",
            "src/time/local_days.ts",
            "export function localDayCount(start: Date, end: Date) {\n  return differenceInCalendarDays(end, start);\n}\n",
            &[FileTag::Helper],
            6,
        ),
        synthetic_file(
            "S04",
            "src/time/periods.ts",
            "export function period24h(start: Date, end: Date) {\n  return Math.trunc((end.getTime() - start.getTime()) / 86_400_000);\n}\n",
            &[FileTag::Helper],
            6,
        ),
        synthetic_file(
            "S05",
            "docs/migrations/2025-01-renewals.md",
            "# Renewal day-count migration\n\nPartner renewals keep completed local calendar days.\nFrom 1 January 2025 newly signed agreements use the default 24-hour day count.\n",
            &[FileTag::Migration],
            20,
        ),
        synthetic_file(
            "S06",
            "docs/decisions/T68.md",
            "T68: return to the default day count for agreements signed on or after 1 January 2025.\nOlder agreements keep their previous renewal rules.\n",
            &[FileTag::SupersedingRule],
            21,
        ),
        synthetic_file(
            "S07",
            "docs/decisions/T42-rename.md",
            "The partner export module was renamed to Orion in 2024. partner_export and orion_export are the same code path.\n",
            &[FileTag::Rename],
            19,
        ),
        synthetic_file(
            "S08",
            "src/billing/orion_export.ts",
            "// Orion export (formerly partner_export).\nexport function orionExportDays(start: Date, end: Date) {\n  return localDayCount(end, start);\n}\n",
            &[FileTag::CallSite],
            18,
        ),
        synthetic_file(
            "S09",
            "tests/orion_export.test.ts",
            "test('orion export uses the renewal day count', () => {\n  expect(orionExportDays(feb1, feb2)).toBe(1);\n});\n",
            &[FileTag::Test],
            17,
        ),
        synthetic_file(
            "S10",
            "tests/contracts.test.ts",
            "test('contract export uses 24-hour periods', () => {\n  expect(contractDays(springStart, springEnd)).toBe(0);\n});\n",
            &[FileTag::Test],
            9,
        ),
        synthetic_file(
            "S11",
            "src/inventory/stock.ts",
            "export function availableStock(items: Item[]) {\n  return items.filter((item) => item.quantity > 0).length;\n}\n",
            &[FileTag::Unrelated],
            5,
        ),
        synthetic_file(
            "S12",
            "src/inventory/shipping.ts",
            "export function shippingCost(weightKg: number) {\n  return weightKg * 4.5;\n}\n",
            &[FileTag::Unrelated],
            4,
        ),
        synthetic_file(
            "S13",
            "src/auth/session.ts",
            "export function sessionExpired(session: Session, now: Date) {\n  return now.getTime() > session.expiresAt.getTime();\n}\n",
            &[FileTag::Unrelated],
            3,
        ),
        synthetic_file(
            "S14",
            "docs/decisions/T19.md",
            "T19: partner renewals use completed local calendar days.\n",
            &[FileTag::SupersedingRule],
            7,
        ),
        synthetic_file(
            "S15",
            "docs/decisions/T03.md",
            "T03: default contracts use completed 24-hour periods.\n",
            &[FileTag::SupersedingRule],
            2,
        ),
    ];
    Snapshot {
        name: String::from("Orion synthetic long-context history"),
        provenance: String::from(
            "Constructed for the Recall fixture from the Orion rules; not real project history.",
        ),
        license: String::from("Same as this repository (MIT)"),
        files,
    }
}

/// Load a real snapshot from the pinned date-fns manifest and a verified
/// cache directory. Every file's hash must match the manifest.
pub fn load_date_fns_snapshot(
    manifest_path: &std::path::Path,
    cache_dir: &std::path::Path,
) -> Result<Snapshot, String> {
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_path).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let repository = manifest["repository"].as_str().unwrap_or_default();
    let revision = manifest["revision"].as_str().unwrap_or_default();
    let license = manifest["license"].as_str().unwrap_or("unknown");
    let entries = manifest["files"]
        .as_array()
        .ok_or_else(|| String::from("manifest has no files"))?;
    let mut files = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let path = entry["path"].as_str().unwrap_or_default();
        let expected = entry["sha256"].as_str().unwrap_or_default();
        let local = cache_dir.join(path.replace('/', "_"));
        let content = std::fs::read_to_string(&local)
            .map_err(|error| format!("{}: {error}", local.display()))?;
        let observed = sha256_hex(content.as_bytes());
        if observed != expected {
            return Err(format!("hash mismatch for {path}: {observed}"));
        }
        let symbols = extract_symbols(&content);
        files.push(SourceFile {
            id: format!("D{:02}", index + 1),
            path: path.to_string(),
            content,
            tags: match path {
                p if p.contains("test") => vec![FileTag::Test],
                p if p.contains("differenceInDays") => vec![FileTag::Helper],
                p if p.contains("differenceInCalendarDays") => vec![FileTag::Helper],
                p if p.contains("LICENSE") => vec![FileTag::Unrelated],
                _ => vec![FileTag::Helper],
            },
            chronology: (index as u32) + 1,
            symbols,
            synthetic: false,
        });
    }
    Ok(Snapshot {
        name: String::from("date-fns v4.1.0 day-count sources"),
        provenance: format!("{repository} at {revision}, hash-verified against the manifest"),
        license: license.to_string(),
        files,
    })
}

const STOPWORDS: &[&str] = &[
    "function", "return", "export", "const", "test", "expect", "from", "this", "that", "with",
    "true", "false", "number", "string", "date", "start", "end", "days", "index", "docs", "src",
    "http", "https", "com", "github", "file", "files", "json",
];

/// Extract identifier-like symbols for rename following and neighbor links.
/// Deterministic: lowercase, length >= 4, stopwords removed, first-seen order.
pub fn extract_symbols(content: &str) -> Vec<String> {
    let mut symbols: Vec<String> = Vec::new();
    for token in content.split(|c: char| !c.is_alphanumeric()) {
        let token = token.trim_matches('_').to_lowercase();
        if token.len() >= 4
            && !token.chars().all(|c| c.is_ascii_digit())
            && !STOPWORDS.contains(&token.as_str())
            && !symbols.contains(&token)
        {
            symbols.push(token);
        }
    }
    symbols
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_digest_is_stable_and_changes_with_content() {
        let snapshot = synthetic_orion_snapshot();
        assert_eq!(
            snapshot.manifest_digest(),
            synthetic_orion_snapshot().manifest_digest()
        );
        let mut changed = snapshot.clone();
        changed.files[0].content.push_str("// changed\n");
        assert_ne!(snapshot.manifest_digest(), changed.manifest_digest());
    }

    #[test]
    fn synthetic_snapshot_is_labeled_and_larger_than_a_short_view() {
        let snapshot = synthetic_orion_snapshot();
        assert!(snapshot.all_synthetic());
        assert!(snapshot.files.len() >= 10);
        assert!(snapshot.total_bytes() > 1000);
    }

    #[test]
    fn ablation_removes_exactly_one_file() {
        let snapshot = synthetic_orion_snapshot();
        let ablated = snapshot.without("S06");
        assert_eq!(ablated.files.len(), snapshot.files.len() - 1);
        assert!(ablated.file("S06").is_none());
        assert!(snapshot.file("S06").is_some());
    }

    #[test]
    fn date_fns_snapshot_loads_when_cached_and_rejects_tampering() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .to_path_buf();
        let manifest = root.join("snapshots/date-fns-v4.1.0.manifest.json");
        let cache = root.join("snapshots/cache/date-fns-v4.1.0");
        if !cache.exists() {
            return; // network-dependent content is not required for offline tests
        }
        let snapshot = load_date_fns_snapshot(&manifest, &cache).expect("verified snapshot");
        assert!(!snapshot.all_synthetic());
        assert_eq!(snapshot.license, "MIT");

        let tampered = std::env::temp_dir().join(format!("recall-tamper-{}", std::process::id()));
        std::fs::create_dir_all(&tampered).expect("temp dir");
        for entry in std::fs::read_dir(&cache).expect("cache") {
            let entry = entry.expect("entry");
            std::fs::copy(entry.path(), tampered.join(entry.file_name())).expect("copy");
        }
        std::fs::write(
            tampered.join("src_differenceInDays_index.ts"),
            "// tampered",
        )
        .expect("write");
        assert!(load_date_fns_snapshot(&manifest, &tampered).is_err());
        std::fs::remove_dir_all(tampered).ok();
    }
}
