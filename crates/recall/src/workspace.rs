//! Disposable workspace snapshot and bounded typed edits.
//!
//! The workspace is a small in-memory copy of the files a run may touch.
//! Edits are typed (helper plus ordered arguments), validated by the host
//! against the approved caller and the snapshot digest, and rendered as a
//! unified diff. The user's checkout is never modified.

use crate::sha256::sha256_hex;

/// One caller file in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerFile {
    pub id: &'static str,
    pub path: &'static str,
    /// Current call site, e.g. `local_day_count(span.end, span.start)`.
    pub call: String,
    /// Whether this caller may be edited in this run.
    pub editable: bool,
}

impl CallerFile {
    pub fn source(&self) -> String {
        format!(
            "// {path}\nuse crate::day_count::{{local_day_count, period_24h}};\nuse crate::TimeSpan;\n\n/// {id}\npub fn export_days(span: TimeSpan) -> u32 {{\n    {call}\n}}\n",
            path = self.path,
            id = self.id,
            call = self.call
        )
    }

    pub fn digest(&self) -> String {
        sha256_hex(self.source().as_bytes())
    }
}

/// Immutable snapshot of the workspace at observation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSnapshot {
    pub files: Vec<CallerFile>,
}

impl WorkspaceSnapshot {
    /// Digest of the whole snapshot, stable and order-sensitive.
    pub fn digest(&self) -> String {
        let mut material = String::new();
        for file in &self.files {
            material.push_str(&file.digest());
            material.push('\n');
        }
        sha256_hex(material.as_bytes())
    }

    pub fn file(&self, id: &str) -> Option<&CallerFile> {
        self.files.iter().find(|file| file.id == id)
    }

    /// Fresh disposable copy; the snapshot itself is immutable.
    pub fn disposable_copy(&self) -> WorkspaceSnapshot {
        self.clone()
    }
}

/// Allowed helpers. Anything else is rejected before rendering a diff.
pub const ALLOWED_HELPERS: [&str; 2] = ["local_day_count", "period_24h"];

/// The caller's parameters, in declaration order.
pub const CALLER_PARAMETERS: [&str; 2] = ["span.start", "span.end"];

/// A bounded edit: invoke `helper` with the caller's parameters in `arguments`
/// order, against the snapshot whose digest the edit claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedEdit {
    pub helper: String,
    pub arguments: Vec<String>,
    pub expected_old_digest: String,
}

impl TypedEdit {
    pub fn call(&self) -> String {
        format!("{}({})", self.helper, self.arguments.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    UnknownTarget(String),
    TargetNotEditable(String),
    UnknownHelper(String),
    UnknownArgument(String),
    WrongArgumentCount { expected: usize, observed: usize },
    DigestMismatch { expected: String, observed: String },
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::UnknownTarget(id) => write!(f, "edit targets unknown caller {id}"),
            EditError::TargetNotEditable(id) => {
                write!(f, "caller {id} is outside the approved scope")
            }
            EditError::UnknownHelper(name) => write!(f, "helper {name} is not permitted"),
            EditError::UnknownArgument(name) => {
                write!(f, "argument {name} is not a caller parameter")
            }
            EditError::WrongArgumentCount { expected, observed } => {
                write!(f, "expected {expected} arguments, observed {observed}")
            }
            EditError::DigestMismatch { expected, observed } => write!(
                f,
                "edit was made against a different snapshot (expected {}, current {})",
                short(expected),
                short(observed)
            ),
        }
    }
}

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

/// Validated, rendered edit ready to apply to a disposable copy.
#[derive(Debug, Clone)]
pub struct RenderedEdit {
    pub caller_id: String,
    pub before_digest: String,
    pub after_digest: String,
    pub diff: String,
    pub after_source: String,
}

/// Validate a typed edit against the snapshot.
///
/// Rejects unknown or non-editable targets, unpermitted helpers, arguments
/// that are not the caller's own parameters, a missing or stale base digest
/// and a concurrent change to the target file.
pub fn validate_and_render(
    snapshot: &WorkspaceSnapshot,
    target: &str,
    edit: &TypedEdit,
) -> Result<RenderedEdit, EditError> {
    let file = snapshot
        .file(target)
        .ok_or_else(|| EditError::UnknownTarget(target.to_string()))?;
    if !file.editable {
        return Err(EditError::TargetNotEditable(target.to_string()));
    }
    if !ALLOWED_HELPERS.contains(&edit.helper.as_str()) {
        return Err(EditError::UnknownHelper(edit.helper.clone()));
    }
    if edit.arguments.len() != CALLER_PARAMETERS.len() {
        return Err(EditError::WrongArgumentCount {
            expected: CALLER_PARAMETERS.len(),
            observed: edit.arguments.len(),
        });
    }
    for argument in &edit.arguments {
        if !CALLER_PARAMETERS.contains(&argument.as_str()) {
            return Err(EditError::UnknownArgument(argument.clone()));
        }
    }
    if edit.expected_old_digest.is_empty() {
        return Err(EditError::DigestMismatch {
            expected: String::from("(no digest claimed)"),
            observed: file.digest(),
        });
    }
    if edit.expected_old_digest != file.digest() {
        return Err(EditError::DigestMismatch {
            expected: edit.expected_old_digest.clone(),
            observed: file.digest(),
        });
    }

    let mut edited = file.clone();
    edited.call = edit.call();
    let after_source = edited.source();
    let after_digest = sha256_hex(after_source.as_bytes());
    let diff = unified_diff(file.path, &file.source(), &after_source);
    Ok(RenderedEdit {
        caller_id: target.to_string(),
        before_digest: file.digest(),
        after_digest,
        diff,
        after_source,
    })
}

/// Apply a rendered edit to a fresh disposable copy, leaving the original
/// snapshot untouched.
pub fn apply_to_copy(snapshot: &WorkspaceSnapshot, rendered: &RenderedEdit) -> WorkspaceSnapshot {
    let mut copy = snapshot.disposable_copy();
    for file in &mut copy.files {
        if file.id == rendered.caller_id {
            file.call = parse_call(&rendered.after_source);
        }
    }
    copy
}

/// Extract the call expression from a rendered caller source.
pub fn parse_call(source: &str) -> String {
    source
        .lines()
        .map(str::trim)
        .find(|line| line.contains('(') && line.ends_with(')') && !line.starts_with("//"))
        .unwrap_or("")
        .to_string()
}

/// Minimal unified diff with three lines of context.
pub fn unified_diff(path: &str, before: &str, after: &str) -> String {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut first_diff = 0;
    while first_diff < old.len().min(new.len()) && old[first_diff] == new[first_diff] {
        first_diff += 1;
    }
    let mut suffix = 0;
    while suffix
        < old
            .len()
            .saturating_sub(first_diff)
            .min(new.len().saturating_sub(first_diff))
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let context_start = first_diff.saturating_sub(3);
    let old_end = (old.len() - suffix + 3).min(old.len());
    let new_end = (new.len() - suffix + 3).min(new.len());
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n");
    diff.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        context_start + 1,
        old_end - context_start,
        context_start + 1,
        new_end - context_start
    ));
    for line in &old[context_start..first_diff] {
        diff.push_str(&format!(" {line}\n"));
    }
    for line in &old[first_diff..old.len() - suffix] {
        diff.push_str(&format!("-{line}\n"));
    }
    for line in &new[first_diff..new.len() - suffix] {
        diff.push_str(&format!("+{line}\n"));
    }
    for line in &old[old.len() - suffix..old_end] {
        diff.push_str(&format!(" {line}\n"));
    }
    diff
}

/// The fixture workspace: the approved Orion caller plus an unaffected
/// contract caller.
pub fn orion_workspace() -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        files: vec![
            CallerFile {
                id: "C77",
                path: "src/orion_export.rs",
                call: String::from("local_day_count(span.end, span.start)"),
                editable: true,
            },
            CallerFile {
                id: "C78",
                path: "src/contract_export.rs",
                call: String::from("period_24h(span.start, span.end)"),
                editable: false,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_with(helper: &str, arguments: &[&str], digest: &str) -> TypedEdit {
        TypedEdit {
            helper: helper.to_string(),
            arguments: arguments.iter().map(|a| a.to_string()).collect(),
            expected_old_digest: digest.to_string(),
        }
    }

    fn edit(helper: &str, arguments: &[&str]) -> TypedEdit {
        let digest = orion_workspace().file("C77").unwrap().digest();
        edit_with(helper, arguments, &digest)
    }

    #[test]
    fn valid_edit_renders_a_diff_and_changes_the_digest() {
        let snapshot = orion_workspace();
        let rendered = validate_and_render(
            &snapshot,
            "C77",
            &edit("period_24h", &["span.start", "span.end"]),
        )
        .expect("valid edit");
        assert_ne!(rendered.before_digest, rendered.after_digest);
        assert!(rendered
            .diff
            .contains("-    local_day_count(span.end, span.start)"));
        assert!(rendered
            .diff
            .contains("+    period_24h(span.start, span.end)"));
    }

    #[test]
    fn non_editable_caller_is_rejected() {
        let snapshot = orion_workspace();
        let digest = snapshot.file("C78").unwrap().digest();
        let error = validate_and_render(
            &snapshot,
            "C78",
            &edit_with("local_day_count", &["span.start", "span.end"], &digest),
        )
        .unwrap_err();
        assert_eq!(error, EditError::TargetNotEditable(String::from("C78")));
    }

    #[test]
    fn unknown_target_and_helper_are_rejected() {
        let snapshot = orion_workspace();
        assert!(matches!(
            validate_and_render(
                &snapshot,
                "C99",
                &edit("period_24h", &["span.start", "span.end"])
            ),
            Err(EditError::UnknownTarget(_))
        ));
        assert!(matches!(
            validate_and_render(
                &snapshot,
                "C77",
                &edit("week_count", &["span.start", "span.end"])
            ),
            Err(EditError::UnknownHelper(_))
        ));
    }

    #[test]
    fn foreign_arguments_are_rejected() {
        let snapshot = orion_workspace();
        assert!(matches!(
            validate_and_render(
                &snapshot,
                "C77",
                &edit("period_24h", &["span.start", "env"])
            ),
            Err(EditError::UnknownArgument(_))
        ));
        assert!(matches!(
            validate_and_render(&snapshot, "C77", &edit("period_24h", &["span.start"])),
            Err(EditError::WrongArgumentCount { .. })
        ));
    }

    #[test]
    fn changed_digest_blocks_the_edit() {
        let snapshot = orion_workspace();
        let error = validate_and_render(
            &snapshot,
            "C77",
            &edit_with(
                "period_24h",
                &["span.start", "span.end"],
                "0000000000000000000000000000000000000000000000000000000000000000",
            ),
        )
        .unwrap_err();
        assert!(matches!(error, EditError::DigestMismatch { .. }));
    }

    #[test]
    fn missing_digest_claim_blocks_the_edit() {
        let snapshot = orion_workspace();
        let error = validate_and_render(
            &snapshot,
            "C77",
            &edit_with("period_24h", &["span.start", "span.end"], ""),
        )
        .unwrap_err();
        assert!(matches!(error, EditError::DigestMismatch { .. }));
    }

    #[test]
    fn concurrent_edit_is_detected_by_the_stale_digest() {
        let snapshot = orion_workspace();
        let stale_digest = snapshot.file("C77").unwrap().digest();
        let mut changed = snapshot.clone();
        changed.files[0].call = String::from("period_24h(span.start, span.end)");
        let error = validate_and_render(
            &changed,
            "C77",
            &edit_with("period_24h", &["span.start", "span.end"], &stale_digest),
        )
        .unwrap_err();
        assert!(matches!(error, EditError::DigestMismatch { .. }));
    }

    #[test]
    fn applying_to_a_copy_leaves_the_snapshot_unchanged() {
        let snapshot = orion_workspace();
        let rendered = validate_and_render(
            &snapshot,
            "C77",
            &edit("period_24h", &["span.start", "span.end"]),
        )
        .expect("valid edit");
        let copy = apply_to_copy(&snapshot, &rendered);
        assert_eq!(snapshot, orion_workspace());
        assert_eq!(
            copy.file("C77").unwrap().call,
            "period_24h(span.start, span.end)"
        );
    }
}
