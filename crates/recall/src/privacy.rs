//! Engine-owned sensitive-data policy.
//!
//! One detector is shared by every boundary that can transmit or persist text:
//! the blocking decision transport, the async chat and agent transports, the
//! plain REPL, the terminal workspace and the session store. It recognizes a
//! small set of well-known credential shapes and reports only a category and a
//! span - never the matching value.
//!
//! Limits are deliberate and documented: this is pattern-based detection, not
//! proof. It cannot recognize an arbitrary secret with no distinctive shape
//! (a passphrase, a private identifier, a credential split across messages),
//! and it errs toward accepting ambiguous text so ordinary source code and
//! documentation stay usable. A clean scan is not a guarantee.

use crate::provider::{ProviderError, SecretKind};

/// What a match looks like. The label is safe to show: it never contains the
/// matching text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveKind {
    ApiKey,
    PrivateKey,
    BearerToken,
    AssignedCredential,
}

impl SensitiveKind {
    pub fn label(self) -> &'static str {
        match self {
            SensitiveKind::ApiKey => "API key",
            SensitiveKind::PrivateKey => "private key",
            SensitiveKind::BearerToken => "bearer token",
            SensitiveKind::AssignedCredential => "credential value",
        }
    }

    fn provider(self) -> SecretKind {
        match self {
            SensitiveKind::ApiKey => SecretKind::ApiKey,
            SensitiveKind::PrivateKey => SecretKind::PrivateKey,
            SensitiveKind::BearerToken => SecretKind::BearerToken,
            SensitiveKind::AssignedCredential => SecretKind::AssignedCredential,
        }
    }
}

/// Where a match is. The value itself is never retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitiveMatch {
    pub kind: SensitiveKind,
    pub start: usize,
    pub end: usize,
}

/// The first credential-like value in `text`, if any.
pub fn find(text: &str) -> Option<SensitiveMatch> {
    let mut best: Option<SensitiveMatch> = None;
    let mut consider = |candidate: Option<SensitiveMatch>| {
        if let Some(candidate) = candidate {
            if best.map(|current| candidate.start < current.start) != Some(false) {
                best = Some(candidate);
            }
        }
    };
    consider(find_prefixed(text));
    consider(find_private_key(text));
    consider(find_bearer(text));
    consider(find_assigned(text));
    best
}

/// Refuse text that carries a credential-like value. The error names the
/// category, never the value.
pub fn check(text: &str) -> Result<(), ProviderError> {
    match find(text) {
        Some(found) => Err(ProviderError::SecretInRequest(found.kind.provider())),
        None => Ok(()),
    }
}

/// Replace every credential-like span with a category marker. Used by
/// `Debug` implementations so diagnostics can never print the value.
pub fn redact(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(found) = find(rest) {
        output.push_str(&rest[..found.start]);
        output.push_str("[redacted: ");
        output.push_str(found.kind.label());
        output.push(']');
        rest = &rest[found.end..];
    }
    output.push_str(rest);
    output
}

fn is_token_char(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(character, '-' | '_' | '.' | '+' | '/' | '=' | '~')
}

fn token_run(text: &str) -> &str {
    let end = text
        .char_indices()
        .find(|(_, character)| !is_token_char(*character))
        .map(|(offset, _)| offset)
        .unwrap_or(text.len());
    &text[..end]
}

/// Obvious placeholders, examples and templates are not credentials.
fn is_placeholder(value: &str) -> bool {
    let value = value.trim_matches(|character| matches!(character, '"' | '\'' | '`'));
    if value.is_empty() {
        return true;
    }
    if value
        .chars()
        .any(|character| matches!(character, '<' | '>' | '{' | '}' | '$' | '%' | '…' | '*'))
    {
        return true;
    }
    if value.contains("...") {
        return true;
    }
    if value
        .chars()
        .all(|character| matches!(character, 'x' | 'X' | '.' | '-' | '_' | ' '))
    {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    const WORDS: &[&str] = &[
        "your_key_here",
        "your-key-here",
        "your_api_key",
        "your-api-key",
        "example",
        "placeholder",
        "redacted",
        "dummy",
        "fake",
        "changeme",
        "todo",
        "none",
        "null",
    ];
    if WORDS.contains(&lower.as_str()) {
        return true;
    }
    // The provider documentation's canonical sample keys contain
    // "EXAMPLE"; a real key essentially never does.
    if lower.contains("example") {
        return true;
    }
    ["your", "placeholder", "redacted", "dummy", "fake"]
        .iter()
        .any(|word| lower.starts_with(word))
}

/// Longest hyphen/underscore-separated segment of a value.
fn longest_segment(value: &str) -> usize {
    value
        .split(['-', '_'])
        .map(|segment| segment.len())
        .max()
        .unwrap_or(0)
}

/// Well-known credential prefixes and the shortest body accepted for each.
///
/// `sk-` is also an ordinary word fragment ("risk-free", "task-list"), so its
/// body must look like a key: a long unbroken segment and at least one digit.
const PREFIX_RULES: &[(&str, usize)] = &[
    ("sk-", 20),
    ("sk_live_", 16),
    ("sk_test_", 16),
    ("ghp_", 30),
    ("gho_", 30),
    ("ghu_", 30),
    ("ghs_", 30),
    ("ghr_", 30),
    ("github_pat_", 20),
    ("AIza", 30),
    ("AKIA", 16),
    ("xoxb-", 20),
    ("xoxp-", 20),
];

fn find_prefixed(text: &str) -> Option<SensitiveMatch> {
    let mut earliest: Option<SensitiveMatch> = None;
    for (prefix, minimum) in PREFIX_RULES {
        for (start, _) in text.match_indices(prefix) {
            if earliest.map(|found| start >= found.start) == Some(true) {
                break;
            }
            let body_start = start + prefix.len();
            let body = token_run(&text[body_start..]);
            if body.len() < *minimum || is_placeholder(body) {
                continue;
            }
            if *prefix == "sk-"
                && !(body.chars().any(|c| c.is_ascii_digit()) && longest_segment(body) >= 20)
            {
                continue;
            }
            if *prefix == "AKIA"
                && !body
                    .chars()
                    .take(16)
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                continue;
            }
            earliest = Some(SensitiveMatch {
                kind: SensitiveKind::ApiKey,
                start,
                end: body_start + body.len(),
            });
            break;
        }
    }
    earliest
}

fn find_private_key(text: &str) -> Option<SensitiveMatch> {
    const MARKER: &str = "PRIVATE KEY-----";
    let mut search = 0;
    while let Some(position) = text[search..].find(MARKER) {
        let marker_start = search + position;
        let header_start = text[..marker_start]
            .rfind("-----BEGIN")
            .unwrap_or(marker_start);
        let body_start = marker_start + MARKER.len();
        let mut base64 = 0usize;
        let mut end = body_start;
        for (offset, character) in text[body_start..].char_indices() {
            if character.is_ascii_alphanumeric() || matches!(character, '+' | '/' | '=') {
                base64 += 1;
                end = body_start + offset + character.len_utf8();
            } else if matches!(character, '\n' | '\r' | ' ' | '\t') {
                continue;
            } else {
                break;
            }
        }
        // A header alone in documentation is ordinary text; a header with an
        // encoded body is a key, real or synthetic.
        if base64 >= 32 {
            return Some(SensitiveMatch {
                kind: SensitiveKind::PrivateKey,
                start: header_start,
                end,
            });
        }
        search = body_start;
    }
    None
}

fn find_bearer(text: &str) -> Option<SensitiveMatch> {
    const PREFIX: &str = "Bearer ";
    let mut search = 0;
    while let Some(position) = text[search..].find(PREFIX) {
        let start = search + position;
        let body_start = start + PREFIX.len();
        let body = token_run(&text[body_start..]);
        if body.len() >= 20
            && !is_placeholder(body)
            && (body.chars().any(|c| c.is_ascii_digit()) || body.contains('.'))
        {
            return Some(SensitiveMatch {
                kind: SensitiveKind::BearerToken,
                start,
                end: body_start + body.len(),
            });
        }
        search = body_start;
    }
    None
}

/// Assignment names that usually hold a credential, lower-case.
const ASSIGNMENT_NAMES: &[&str] = &[
    "api_key",
    "apikey",
    "api-key",
    "secret_key",
    "secret-key",
    "client_secret",
    "access_token",
    "auth_token",
    "password",
    "passwd",
];

fn assigned_value_looks_secret(name: &str, value: &str, quoted: bool) -> bool {
    if value.is_empty() || value.contains(char::is_whitespace) || is_placeholder(value) {
        return false;
    }
    let minimum = if name.contains("passw") { 8 } else { 12 };
    if value.len() < minimum {
        return false;
    }
    let has_letter = value.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = value.chars().any(|c| c.is_ascii_digit());
    let has_secret_symbol = value
        .chars()
        .any(|c| matches!(c, '!' | '@' | '#' | '$' | '%' | '^' | '&' | '*' | '+' | '='));
    if !has_letter {
        return false;
    }
    if quoted {
        has_digit || has_secret_symbol
    } else {
        // An unquoted value in code is often an expression
        // (`std::env::var("X")`, `config.api_key`); a literal key has digits
        // and is long.
        has_digit && value.len() >= 16
    }
}

fn find_assigned(text: &str) -> Option<SensitiveMatch> {
    let mut earliest: Option<SensitiveMatch> = None;
    let consider = |earliest: &mut Option<SensitiveMatch>, candidate: SensitiveMatch| {
        if earliest.map(|found| candidate.start < found.start) != Some(false) {
            *earliest = Some(candidate);
        }
    };
    for name in ASSIGNMENT_NAMES {
        for (start, _) in text.match_indices(name) {
            if start > 0 {
                let previous = text[..start].chars().next_back().unwrap_or(' ');
                if previous.is_ascii_alphanumeric() || matches!(previous, '_' | '-') {
                    continue;
                }
            }
            let after_name = start + name.len();
            let rest = &text[after_name..];
            let spaced = rest.trim_start_matches([' ', '\t']);
            let Some(after_separator) = spaced.strip_prefix(['=', ':']) else {
                continue;
            };
            let value_text = after_separator.trim_start_matches([' ', '\t']);
            let (value, end_offset, quoted) = match value_text.chars().next() {
                Some(quote @ ('"' | '\'' | '`')) => {
                    let body = &value_text[quote.len_utf8()..];
                    match body.find(quote) {
                        Some(close) => (&body[..close], 1 + close + 1, true),
                        None => continue,
                    }
                }
                _ => {
                    let token = token_run(value_text);
                    (token, token.len(), false)
                }
            };
            if !assigned_value_looks_secret(name, value, quoted) {
                continue;
            }
            let value_start = text.len() - value_text.len();
            consider(
                &mut earliest,
                SensitiveMatch {
                    kind: SensitiveKind::AssignedCredential,
                    start,
                    end: value_start + end_offset,
                },
            );
        }
    }
    // `GITHUB_TOKEN=...` / `SUBQ_API_KEY=...`: an upper-case environment-style
    // name ending in a credential suffix.
    for (start, character) in text.char_indices() {
        if character != '=' {
            continue;
        }
        let name: String = text[..start]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let upper = name.to_ascii_uppercase();
        let credential_name = ["_KEY", "_TOKEN", "_SECRET", "_PASSWORD"]
            .iter()
            .any(|suffix| upper.ends_with(suffix));
        if !credential_name {
            continue;
        }
        let value_text = text[start + 1..].trim_start_matches([' ', '\t']);
        let token = token_run(value_text);
        if assigned_value_looks_secret("api_key", token, false) {
            let value_start = text.len() - value_text.len();
            consider(
                &mut earliest,
                SensitiveMatch {
                    kind: SensitiveKind::AssignedCredential,
                    start,
                    end: value_start + token.len(),
                },
            );
        }
    }
    earliest
}

/// A synthetic credential with a real key's shape, assembled at runtime so
/// the repository itself never contains a credential-shaped literal. Test
/// code only.
#[cfg(test)]
pub fn synthetic_test_key() -> String {
    ["sk", "live", "4f9aQ2mZ7bX1cV8nR3tY6uW0pL5kJ2hG9"].join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// More synthetic values with a credential's shape, assembled at runtime
    /// for the same reason. They are invented for these tests.
    fn synthetic_github() -> String {
        ["ghp", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5"].join("_")
    }
    fn synthetic_google() -> String {
        ["AIza", "SyD-4f9aQ2mZ7bX1cV8nR3tY6uW0pL5kJ2hG"].concat()
    }
    fn synthetic_pem() -> String {
        format!(
            "-----BEGIN {}-----\nMIIEowIBAAKCAQEA4f9aQ2mZ7bX1cV8nR3tY6uW0pL5kJ2hG9sD3\n-----END {}-----",
            "RSA PRIVATE KEY", "RSA PRIVATE KEY"
        )
    }
    const SYNTHETIC_BEARER: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MjQyIn0.c2lnbmF0dXJlLXZhbHVl";

    fn kind(text: &str) -> Option<SensitiveKind> {
        find(text).map(|found| found.kind)
    }

    #[test]
    fn well_known_key_shapes_are_detected() {
        assert_eq!(kind(&synthetic_test_key()), Some(SensitiveKind::ApiKey));
        assert_eq!(kind(&synthetic_github()), Some(SensitiveKind::ApiKey));
        assert_eq!(kind(&synthetic_google()), Some(SensitiveKind::ApiKey));
        assert_eq!(
            kind(&["AKIA", "4F9AQ2MZ7BX1CV8N"].concat()),
            Some(SensitiveKind::ApiKey)
        );
        assert_eq!(kind(&synthetic_pem()), Some(SensitiveKind::PrivateKey));
        assert_eq!(
            kind(&format!("Authorization: Bearer {SYNTHETIC_BEARER}")),
            Some(SensitiveKind::BearerToken)
        );
        assert_eq!(
            kind(&format!("api_key = \"{}\"", "4f9aQ2mZ7bX1cV8n")),
            Some(SensitiveKind::AssignedCredential)
        );
        assert_eq!(
            kind(&format!(
                "GITHUB_TOKEN={}",
                "f9a2b7c1d4e8f0a3b6c9d2e5f8a1b4c7"
            )),
            Some(SensitiveKind::AssignedCredential)
        );
        assert_eq!(
            kind(&format!("password = \"{}\"", "h4rder!pass")),
            Some(SensitiveKind::AssignedCredential)
        );
    }

    #[test]
    fn ordinary_source_and_documentation_are_accepted() {
        for text in [
            "The risk-free rate applies to task-management discussions.",
            "A disk-usage report and a mask-generation setting.",
            "let api_key = std::env::var(\"SUBQ_API_KEY\").ok();",
            "let token = request.headers.authorization.clone();",
            "if password.len() < 8 { reject }",
            "api_key = <your key>",
            "Authorization: Bearer <token>",
            "The header -----BEGIN is followed by an encoded body.",
            "-----BEGIN RSA PRIVATE KEY----- (a header alone in docs)",
            "sk-abc123 is a short example, not a key",
            "ghp_short",
            "api_key=YOUR_API_KEY_HERE",
            "password = \"must be at least 8 characters\"",
            "const MASK-2024 = 1; // mask-2024 is a name",
            "AKIAIOSFODNN7EXAMPLE",
            "use sk-learn-machine-learning-tutorial",
            "disk-usage-investigation-report",
        ] {
            assert_eq!(find(text), None, "{text:?} was flagged");
        }
    }

    #[test]
    fn redaction_hides_the_value_but_keeps_the_surrounding_text() {
        let key = synthetic_test_key();
        let text = format!("here is {key} for you");
        let redacted = redact(&text);
        assert!(!redacted.contains(&key));
        assert!(redacted.contains("here is "));
        assert!(redacted.contains("for you"));
        assert!(redacted.contains("[redacted: API key]"));
    }

    #[test]
    fn the_repository_source_is_accepted() {
        // A false-positive guard on real code: if this fails, either a
        // credential-shaped literal was added to the source or the detector
        // became too broad. Synthetic test values are assembled at runtime.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![root];
        let mut checked = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
                    continue;
                }
                // This module's own tests deliberately hold crafted
                // adversarial examples (assembled at runtime where possible).
                if path.file_name().and_then(|name| name.to_str()) == Some("privacy.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                assert_eq!(
                    find(&text),
                    None,
                    "{} contains a credential-shaped literal",
                    path.display()
                );
                checked += 1;
            }
        }
        assert!(checked > 10, "the scan covered {checked} files");
    }

    #[test]
    fn the_error_names_a_category_and_never_the_value() {
        let key = synthetic_test_key();
        let error = check(&key).unwrap_err();
        assert_eq!(error, ProviderError::SecretInRequest(SecretKind::ApiKey));
        let message = error.to_string();
        assert!(!message.contains(&key));
        assert!(message.contains("API key"));
        assert!(check("ordinary text").is_ok());
    }
}
