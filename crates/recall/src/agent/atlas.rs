//! Atlas graph tools inside the agent runtime.
//!
//! The graph session lives with the client, not with one run: the terminal
//! keeps a [`AtlasHandle`] for the open workspace and passes it into every
//! agent run, so a follow-up question reuses the index an earlier turn built
//! and an approved edit can refresh it. A run without a client handle gets its
//! own private one - the same code, no persistence.
//!
//! Isolation is structural: the handle is keyed by workspace identity, so a
//! session built for one project is replaced (never reused) when a run opens
//! another. Nothing here sends content to a provider; the result becomes an
//! ordinary, consent-gated observation.

use crate::source_graph::query::{run, AtlasQueryLimits, AtlasResult};
use crate::source_graph::{AtlasSession, SourceIndexLimits};
use crate::tools::{
    AtlasArgs, Cancellation, ToolArguments, ToolFailure, ToolKind, ToolOutcome, ToolRequest,
    ToolStats,
};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A workspace's graph session shared between the client, its runs and its
/// `/atlas` command.
pub type AtlasHandle = Arc<Mutex<Option<AtlasSession>>>;

/// A handle with no session yet.
pub fn new_handle() -> AtlasHandle {
    Arc::new(Mutex::new(None))
}

/// Run `f` against this workspace's session, creating it on first use and
/// replacing it when the workspace identity changed. A poisoned lock is
/// recovered: the index is incremental and self-healing, so continuing is
/// safer than losing the session.
pub fn with_session<R>(
    handle: &AtlasHandle,
    workspace_id: &str,
    f: impl FnOnce(&mut AtlasSession) -> R,
) -> R {
    let mut guard = match handle.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let needs_new = guard
        .as_ref()
        .is_none_or(|session| session.workspace_id() != workspace_id);
    if needs_new {
        *guard = Some(AtlasSession::new(workspace_id));
    }
    f(guard.as_mut().expect("a session was just ensured"))
}

fn failed(
    request: &ToolRequest,
    workspace_id: &str,
    failure: ToolFailure,
    elapsed_ms: u64,
) -> ToolOutcome {
    let mut outcome = ToolOutcome::failed(
        request.operation_id().to_string(),
        workspace_id.to_string(),
        ToolKind::Atlas,
        failure,
    );
    outcome.stats.elapsed_ms = elapsed_ms;
    outcome
}

/// Execute one validated Atlas request against the shared session.
pub fn execute(
    request: &ToolRequest,
    handle: &AtlasHandle,
    scope: &crate::tools::AuthorizedScope,
    cancel: &Cancellation,
) -> ToolOutcome {
    let started = Instant::now();
    let ToolArguments::Atlas(AtlasArgs { query }) = request.arguments() else {
        return failed(
            request,
            scope.workspace_id(),
            ToolFailure::InvalidArguments {
                message: String::from("not an Atlas request"),
            },
            started.elapsed().as_millis() as u64,
        );
    };
    let outcome = with_session(handle, scope.workspace_id(), |session| {
        let operation_started = Instant::now();
        // Every query syncs first: unchanged files are skipped by digest, so
        // this is cheap after the first scan and also self-heals after edits.
        let report = match session.sync(scope, &SourceIndexLimits::defaults(), cancel) {
            Ok(report) => report,
            Err(error) => {
                return failed(
                    request,
                    scope.workspace_id(),
                    ToolFailure::Io {
                        path: None,
                        message: error.to_string(),
                    },
                    operation_started.elapsed().as_millis() as u64,
                )
            }
        };
        match report.stop {
            Some(crate::source_graph::IndexStop::Cancelled) => {
                return failed(
                    request,
                    scope.workspace_id(),
                    ToolFailure::Cancelled,
                    operation_started.elapsed().as_millis() as u64,
                )
            }
            Some(crate::source_graph::IndexStop::Deadline) => {
                return failed(
                    request,
                    scope.workspace_id(),
                    ToolFailure::DeadlineExceeded,
                    operation_started.elapsed().as_millis() as u64,
                )
            }
            None => {}
        }
        let result = run(session.index(), query, &AtlasQueryLimits::defaults());
        let stats = ToolStats {
            elapsed_ms: operation_started.elapsed().as_millis() as u64,
            files_visited: report.files_seen,
            files_skipped: report.files_skipped,
            bytes_scanned: 0,
            bytes_returned: result.model_text().len() as u64,
            result_count: result_entries(&result),
            truncated: report.truncated || result.truncated,
            cancelled: false,
        };
        ToolOutcome::atlas(
            request.operation_id().to_string(),
            scope.workspace_id().to_string(),
            result,
            stats,
        )
    });
    let mut outcome = outcome;
    outcome.stats.elapsed_ms = started.elapsed().as_millis() as u64;
    outcome
}

fn result_entries(result: &AtlasResult) -> usize {
    result.symbols.len()
        + result.callers.len()
        + result.references.len()
        + result.dependencies.len()
        + result.tests.len()
        + result.duplicates.len()
}

/// Re-index exactly the paths an approved write touched, if a session exists.
/// Returns an error note when the refresh itself failed; the index would then
/// simply be refreshed fully by the next query.
pub fn refresh_after_apply(
    handle: &AtlasHandle,
    scope: &crate::tools::AuthorizedScope,
    paths: &[String],
) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut guard = match handle.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let session = guard.as_mut()?;
    if session.workspace_id() != scope.workspace_id() {
        return None;
    }
    session
        .refresh_paths(
            scope,
            paths,
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .err()
        .map(|error| error.to_string())
}

/// The written paths of an applied edit report, for [`refresh_after_apply`].
pub fn applied_paths(apply: &crate::tools::edit::ApplyReport) -> Vec<String> {
    apply
        .applied
        .iter()
        .filter(|patch| !patch.unchanged)
        .map(|patch| patch.path.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_starts_empty() {
        let handle = new_handle();
        assert!(handle.lock().unwrap().is_none());
    }
}
