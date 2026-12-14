//! Disposable project snapshots for verification.
//!
//! A compile or a test needs the project, not just the patched files, but it
//! must never run in the owner's checkout: a build writes target
//! directories, lock files and temporary artifacts, and a test can write
//! anywhere the process can. This module copies the authorized project into a
//! fresh disposable tree, applies only the owner-selected patches there, and
//! records a deterministic manifest of exactly what was staged.
//!
//! The manifest is the snapshot identity. It is computed from the bytes that
//! were actually written - never from what was intended - and re-checked
//! before execution and before a verification result is attached to a
//! proposal. Any change to a staged input invalidates the result.
//!
//! What is copied is the current working tree (including uncommitted
//! changes), not a Git revision: the owner reviews and verifies what is on
//! disk. Exclusions come from the same policy the read tools use, so
//! credentials, private notes and generated output never enter a snapshot.

use crate::process_runtime::{directory_bytes, DisposableDir};
use crate::project::ExclusionKind;
use crate::sha256::sha256_hex;
use crate::tools::edit::EditProposal;
use crate::tools::{AuthorizedScope, Cancellation, EntryKind, ToolFailure};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Bounds for one snapshot. Every one is a refusal, never a silent partial
/// copy: an incomplete snapshot cannot be verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotLimits {
    pub max_files: usize,
    pub max_total_bytes: u64,
    pub max_file_bytes: u64,
    pub deadline: Option<Duration>,
}

impl SnapshotLimits {
    pub fn defaults() -> Self {
        Self {
            max_files: 4_000,
            max_total_bytes: 64 * 1024 * 1024,
            max_file_bytes: 4 * 1024 * 1024,
            deadline: Some(Duration::from_secs(30)),
        }
    }

    /// A tight envelope for tests.
    pub fn compact() -> Self {
        Self {
            max_files: 200,
            max_total_bytes: 4 * 1024 * 1024,
            max_file_bytes: 512 * 1024,
            deadline: Some(Duration::from_secs(10)),
        }
    }
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// Why a snapshot could not be prepared or validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// The preparation was cancelled; the partial copy was removed.
    Cancelled,
    /// The preparation deadline elapsed; the partial copy was removed.
    DeadlineExceeded,
    /// The proposal and the snapshot disagree about identity.
    ProposalMismatch(String),
    /// A patch selected for verification targets an excluded or unauthorized
    /// path, or is a truncated (unreviewable) preview.
    Unauthorized(String),
    /// The workspace no longer matches the proposal (a base digest changed,
    /// a file disappeared or appeared).
    StaleProposal(String),
    /// A required input is missing from the snapshot.
    MissingInput(String),
    /// A bound (files, bytes) was exceeded.
    Limit(String),
    /// The staged bytes do not round-trip to the manifest.
    Integrity(String),
    Io {
        path: Option<String>,
        message: String,
    },
}

impl SnapshotError {
    pub fn label(&self) -> &'static str {
        match self {
            SnapshotError::Cancelled => "snapshot cancelled",
            SnapshotError::DeadlineExceeded => "snapshot deadline exceeded",
            SnapshotError::ProposalMismatch(_) => "proposal mismatch",
            SnapshotError::Unauthorized(_) => "unauthorized snapshot input",
            SnapshotError::StaleProposal(_) => "stale proposal",
            SnapshotError::MissingInput(_) => "missing input",
            SnapshotError::Limit(_) => "snapshot limit",
            SnapshotError::Integrity(_) => "snapshot integrity",
            SnapshotError::Io { .. } => "snapshot io error",
        }
    }
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::Cancelled => write!(f, "snapshot preparation was cancelled"),
            SnapshotError::DeadlineExceeded => {
                write!(f, "snapshot preparation exceeded its deadline")
            }
            SnapshotError::ProposalMismatch(message) => write!(f, "proposal mismatch: {message}"),
            SnapshotError::Unauthorized(message) => {
                write!(f, "unauthorized snapshot input: {message}")
            }
            SnapshotError::StaleProposal(message) => write!(f, "stale proposal: {message}"),
            SnapshotError::MissingInput(message) => write!(f, "missing snapshot input: {message}"),
            SnapshotError::Limit(message) => write!(f, "snapshot limit: {message}"),
            SnapshotError::Integrity(message) => write!(f, "snapshot integrity: {message}"),
            SnapshotError::Io { path, message } => match path {
                Some(path) => write!(f, "{path}: {message}"),
                None => write!(f, "{message}"),
            },
        }
    }
}

impl std::error::Error for SnapshotError {}

impl From<ToolFailure> for SnapshotError {
    fn from(failure: ToolFailure) -> Self {
        match &failure {
            ToolFailure::Cancelled => SnapshotError::Cancelled,
            ToolFailure::DeadlineExceeded => SnapshotError::DeadlineExceeded,
            ToolFailure::Excluded { path, .. } | ToolFailure::Unauthorized { reason: path } => {
                SnapshotError::Unauthorized(format!("{path}: {failure}"))
            }
            ToolFailure::NotFound { path } => SnapshotError::MissingInput(path.clone()),
            _ => SnapshotError::Io {
                path: None,
                message: failure.to_string(),
            },
        }
    }
}

/// One entry of the staged tree: a regular file and its exact content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    pub size: u64,
    pub digest: String,
    pub executable: bool,
}

/// Deterministic identity of a staged project tree.
///
/// Entries are sorted by path and the root digest covers every path, size,
/// content digest and executable bit, so two preparations of the same inputs
/// produce the same identity on every host and in any walk order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotManifest {
    entries: Vec<ManifestEntry>,
    digest: String,
    total_bytes: u64,
}

impl SnapshotManifest {
    /// Measure a tree that the host itself wrote.
    pub fn from_tree(root: &Path) -> Result<Self, SnapshotError> {
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        let mut stack = vec![PathBuf::new()];
        while let Some(relative) = stack.pop() {
            let directory = root.join(&relative);
            let reader = std::fs::read_dir(&directory).map_err(|error| SnapshotError::Io {
                path: Some(relative.display().to_string()),
                message: error.to_string(),
            })?;
            let mut names = Vec::new();
            for entry in reader {
                let entry = entry.map_err(|error| SnapshotError::Io {
                    path: Some(relative.display().to_string()),
                    message: error.to_string(),
                })?;
                names.push(entry.file_name());
            }
            names.sort();
            for name in names {
                let child = relative.join(&name);
                let path = root.join(&child);
                let metadata =
                    std::fs::symlink_metadata(&path).map_err(|error| SnapshotError::Io {
                        path: Some(child.display().to_string()),
                        message: error.to_string(),
                    })?;
                if metadata.is_dir() {
                    stack.push(child);
                } else if metadata.is_file() {
                    let bytes = std::fs::read(&path).map_err(|error| SnapshotError::Io {
                        path: Some(child.display().to_string()),
                        message: error.to_string(),
                    })?;
                    total_bytes += bytes.len() as u64;
                    entries.push(ManifestEntry {
                        path: manifest_path(&child),
                        size: bytes.len() as u64,
                        digest: sha256_hex(&bytes),
                        executable: is_executable(&metadata),
                    });
                }
                // A symlink or device in a staged tree is never followed into
                // the manifest; the snapshot builder never creates one.
            }
        }
        entries.sort_by(|left, right| left.path.cmp(&right.path));
        let digest = manifest_digest(&entries);
        Ok(Self {
            entries,
            digest,
            total_bytes,
        })
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn entries(&self) -> &[ManifestEntry] {
        &self.entries
    }

    pub fn file_count(&self) -> usize {
        self.entries.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn entry(&self, path: &str) -> Option<&ManifestEntry> {
        self.entries
            .binary_search_by(|entry| entry.path.as_str().cmp(path))
            .ok()
            .map(|index| &self.entries[index])
    }

    /// Re-measure exactly the staged inputs and compare them with this
    /// manifest.
    ///
    /// Only the recorded paths are read: a build writes its target directory
    /// and a lock file, and those additions are expected - but any recorded
    /// input that changed or disappeared invalidates the snapshot. This is
    /// deliberately not a fresh walk of the whole tree, so verifying after a
    /// build costs what the project's own sources cost, not what its output
    /// costs.
    pub fn verify_tree(&self, root: &Path) -> ManifestCheck {
        let mut missing = Vec::new();
        let mut modified = Vec::new();
        for expected in &self.entries {
            let path = root.join(&expected.path);
            match std::fs::symlink_metadata(&path) {
                Err(_) => missing.push(expected.path.clone()),
                Ok(metadata) if !metadata.is_file() => modified.push(expected.path.clone()),
                Ok(metadata) => {
                    let matches = std::fs::read(&path)
                        .map(|bytes| {
                            bytes.len() as u64 == expected.size
                                && sha256_hex(&bytes) == expected.digest
                                && is_executable(&metadata) == expected.executable
                        })
                        .unwrap_or(false);
                    if !matches {
                        modified.push(expected.path.clone());
                    }
                }
            }
        }
        ManifestCheck { missing, modified }
    }
}

/// Result of re-validating a staged tree against its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestCheck {
    pub missing: Vec<String>,
    pub modified: Vec<String>,
}

impl ManifestCheck {
    /// Every staged input is still exactly as approved.
    pub fn is_intact(&self) -> bool {
        self.missing.is_empty() && self.modified.is_empty()
    }

    pub fn summary(&self) -> String {
        format!(
            "missing={} modified={}",
            self.missing.len(),
            self.modified.len()
        )
    }
}

fn manifest_digest(entries: &[ManifestEntry]) -> String {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&format!(
            "{} {} {} {}\n",
            entry.path, entry.size, entry.digest, entry.executable
        ));
    }
    sha256_hex(text.as_bytes())
}

fn manifest_path(relative: &Path) -> String {
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// One selected patch as it was applied to the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedSnapshotPatch {
    pub index: usize,
    pub path: String,
    pub kind: crate::tools::edit::PatchKind,
    pub base_digest: Option<String>,
    pub new_digest: String,
}

/// The outcome of removing a snapshot tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed: bool,
    pub attempts: u32,
    pub leftover_bytes: Option<u64>,
}

impl CleanupReport {
    pub fn is_complete(&self) -> bool {
        self.removed
    }

    pub fn summary(&self) -> String {
        if self.removed {
            format!("snapshot removed ({} attempt(s))", self.attempts)
        } else {
            format!(
                "snapshot removal incomplete after {} attempt(s); {} byte(s) left",
                self.attempts,
                self.leftover_bytes.unwrap_or(0)
            )
        }
    }
}

/// A prepared, verified project copy. Dropping it removes the tree; use
/// [`ProjectSnapshot::cleanup`] to get a measured outcome instead.
pub struct ProjectSnapshot {
    id: String,
    dir: DisposableDir,
    manifest: SnapshotManifest,
    applied: Vec<AppliedSnapshotPatch>,
    skipped: Vec<(String, &'static str)>,
    workspace_id: String,
    proposal_id: String,
}

impl ProjectSnapshot {
    /// Copy the authorized workspace, apply the selected patches to the copy
    /// and measure the result.
    ///
    /// `selected` indexes into `proposal.patches`; only those patches are
    /// applied, and only in the snapshot. The original workspace is read and
    /// never written.
    pub fn prepare(
        scope: &AuthorizedScope,
        proposal: &EditProposal,
        selected: &[usize],
        limits: &SnapshotLimits,
        cancel: &Cancellation,
    ) -> Result<Self, SnapshotError> {
        if proposal.workspace_id != scope.workspace_id() {
            return Err(SnapshotError::ProposalMismatch(String::from(
                "the proposal belongs to a different workspace",
            )));
        }
        let deadline = limits.deadline.map(|budget| Instant::now() + budget);
        let checkpoint = |cancel: &Cancellation| -> Result<(), SnapshotError> {
            if cancel.is_cancelled() {
                return Err(SnapshotError::Cancelled);
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(SnapshotError::DeadlineExceeded);
            }
            Ok(())
        };
        checkpoint(cancel)?;

        let dir = DisposableDir::new().map_err(|error| SnapshotError::Io {
            path: None,
            message: error.to_string(),
        })?;
        let id = format!(
            "snapshot-{}-{:x}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );

        // Copy the current working tree, respecting the same exclusions the
        // read tools use. Nothing is followed through a link.
        let mut files = 0usize;
        let mut bytes = 0u64;
        let mut skipped: Vec<(String, &'static str)> = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(relative) = stack.pop() {
            checkpoint(cancel)?;
            // The scope's root is "."; an empty path is not a valid directory.
            let listing = if relative.as_os_str().is_empty() {
                Path::new(".")
            } else {
                relative.as_path()
            };
            let entries = scope.read_directory(listing)?;
            for (name, kind) in entries {
                checkpoint(cancel)?;
                let child = relative.join(&name);
                let display = manifest_path(&child);
                if let Some(exclusion) = exclusion(scope, &child) {
                    skipped.push((display, exclusion));
                    continue;
                }
                match kind {
                    EntryKind::Directory => stack.push(child),
                    EntryKind::File => {
                        let Some(_utf8) = name.to_str() else {
                            skipped.push((display, "non-UTF-8 name"));
                            continue;
                        };
                        let (mut file, metadata) = scope.open_file(&child)?;
                        if metadata.len() > limits.max_file_bytes {
                            return Err(SnapshotError::Limit(format!(
                                "{display}: {} bytes is above the per-file limit of {}",
                                metadata.len(),
                                limits.max_file_bytes
                            )));
                        }
                        let mut content = Vec::with_capacity(metadata.len() as usize);
                        file.read_to_end(&mut content)
                            .map_err(|error| SnapshotError::Io {
                                path: Some(display.clone()),
                                message: error.to_string(),
                            })?;
                        files += 1;
                        bytes += content.len() as u64;
                        if files > limits.max_files {
                            return Err(SnapshotError::Limit(format!(
                                "more than {} files",
                                limits.max_files
                            )));
                        }
                        if bytes > limits.max_total_bytes {
                            return Err(SnapshotError::Limit(format!(
                                "more than {} bytes",
                                limits.max_total_bytes
                            )));
                        }
                        write_staged(&dir, &child, &content)?;
                    }
                    EntryKind::Symlink => skipped.push((display, "symbolic link")),
                    EntryKind::Other => skipped.push((display, "not a regular file")),
                }
            }
        }

        // Apply only the owner-selected patches, in proposal order, after
        // checking that the snapshot still matches the proposal's base.
        let mut seen = std::collections::BTreeSet::new();
        let mut applied = Vec::new();
        for index in selected {
            checkpoint(cancel)?;
            let Some(patch) = proposal.patches.get(*index) else {
                return Err(SnapshotError::ProposalMismatch(format!(
                    "patch index {index} does not exist"
                )));
            };
            if !seen.insert(*index) {
                return Err(SnapshotError::ProposalMismatch(format!(
                    "patch index {index} was selected twice"
                )));
            }
            if patch.diff_truncated {
                return Err(SnapshotError::Unauthorized(format!(
                    "{}: the diff preview is truncated, so the change was not fully reviewed",
                    patch.path
                )));
            }
            let relative = PathBuf::from(&patch.path);
            if exclusion(scope, &relative).is_some() {
                return Err(SnapshotError::Unauthorized(format!(
                    "{} is excluded from the project scope",
                    patch.path
                )));
            }
            let current = dir.read(&relative).ok();
            match patch.kind {
                crate::tools::edit::PatchKind::Update => {
                    let expected = patch.base_digest.as_deref().unwrap_or("");
                    let actual = current.as_deref().map(sha256_hex).unwrap_or_default();
                    if actual != expected {
                        return Err(SnapshotError::StaleProposal(format!(
                            "{} changed in the workspace since the proposal",
                            patch.path
                        )));
                    }
                }
                crate::tools::edit::PatchKind::Create => {
                    if current.is_some() {
                        return Err(SnapshotError::StaleProposal(format!(
                            "{} appeared in the workspace since the proposal",
                            patch.path
                        )));
                    }
                    let parent = relative.parent().unwrap_or(Path::new(""));
                    if !parent.as_os_str().is_empty() && !dir.work().join(parent).is_dir() {
                        return Err(SnapshotError::MissingInput(format!(
                            "{}: the parent directory is missing from the snapshot",
                            patch.path
                        )));
                    }
                }
            }
            let Some(bytes) = proposal.proposed_bytes(*index) else {
                return Err(SnapshotError::ProposalMismatch(format!(
                    "{}: the proposal has no bytes for this patch",
                    patch.path
                )));
            };
            write_staged(&dir, &relative, bytes)?;
            let written = dir.read(&relative).map_err(|error| SnapshotError::Io {
                path: Some(patch.path.clone()),
                message: error.to_string(),
            })?;
            if sha256_hex(&written) != patch.new_digest {
                return Err(SnapshotError::Integrity(format!(
                    "{}: the staged bytes do not match the approved digest",
                    patch.path
                )));
            }
            applied.push(AppliedSnapshotPatch {
                index: *index,
                path: patch.path.clone(),
                kind: patch.kind,
                base_digest: patch.base_digest.clone(),
                new_digest: patch.new_digest.clone(),
            });
        }

        let manifest = SnapshotManifest::from_tree(dir.work())?;
        // Every selected patch must be present exactly as approved.
        for patch in &applied {
            match manifest.entry(&patch.path) {
                Some(entry) if entry.digest == patch.new_digest => {}
                _ => {
                    return Err(SnapshotError::Integrity(format!(
                        "{}: the manifest does not contain the approved bytes",
                        patch.path
                    )))
                }
            }
        }
        Ok(Self {
            id,
            dir,
            manifest,
            applied,
            skipped,
            workspace_id: scope.workspace_id().to_string(),
            proposal_id: proposal.proposal_id.clone(),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The staged project root: the working directory for verification.
    pub fn work(&self) -> &Path {
        self.dir.work()
    }

    /// The disposable root that is removed on cleanup.
    pub fn root(&self) -> &Path {
        self.dir.root()
    }

    /// The disposable tree itself, for the process runtime's entry points.
    pub fn disposable(&self) -> &DisposableDir {
        &self.dir
    }

    pub fn manifest(&self) -> &SnapshotManifest {
        &self.manifest
    }

    pub fn applied(&self) -> &[AppliedSnapshotPatch] {
        &self.applied
    }

    /// Inputs deliberately left out of the snapshot (excluded, links, ...).
    pub fn skipped(&self) -> &[(String, &'static str)] {
        &self.skipped
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn proposal_id(&self) -> &str {
        &self.proposal_id
    }

    /// Re-measure the staged tree against the manifest taken at preparation.
    pub fn verify_integrity(&self) -> ManifestCheck {
        self.manifest.verify_tree(self.dir.work())
    }

    /// Remove the snapshot with a bounded retry, reporting what happened.
    pub fn cleanup(mut self, deadline: Duration) -> CleanupReport {
        let started = Instant::now();
        let mut attempts = 0;
        loop {
            attempts += 1;
            match self.dir.remove_tree() {
                Ok(()) => {
                    return CleanupReport {
                        removed: true,
                        attempts,
                        leftover_bytes: None,
                    }
                }
                Err(_) if started.elapsed() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => {
                    return CleanupReport {
                        removed: false,
                        attempts,
                        leftover_bytes: Some(directory_bytes(self.dir.root())),
                    }
                }
            }
        }
    }
}

impl std::fmt::Debug for ProjectSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectSnapshot")
            .field("id", &self.id)
            .field("manifest", &self.manifest.digest)
            .field("files", &self.manifest.file_count())
            .finish_non_exhaustive()
    }
}

fn exclusion(scope: &AuthorizedScope, relative: &Path) -> Option<&'static str> {
    scope
        .exclusions()
        .exclusion(relative)
        .map(ExclusionKind::label)
}

fn write_staged(dir: &DisposableDir, relative: &Path, bytes: &[u8]) -> Result<(), SnapshotError> {
    let path = dir.work().join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| SnapshotError::Io {
            path: Some(relative.display().to_string()),
            message: error.to_string(),
        })?;
    }
    std::fs::write(&path, bytes).map_err(|error| SnapshotError::Io {
        path: Some(relative.display().to_string()),
        message: error.to_string(),
    })
}
