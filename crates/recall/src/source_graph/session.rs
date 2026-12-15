//! A workspace graph session: one index kept current across queries.
//!
//! [`AtlasSession`] owns the [`SourceIndex`] of exactly one workspace and is
//! the only place that decides when the index is (re)built. Three operations
//! exist:
//!
//! - [`AtlasSession::sync`] walks the authorized scope and indexes what
//!   changed. The index skips unchanged files by content digest, so the first
//!   call is a full scan and every later call is incremental and cheap; it is
//!   also self-healing after edits made outside Recall.
//! - [`AtlasSession::refresh_paths`] is the targeted update after approved
//!   writes: exactly the written paths are re-read (or removed).
//! - [`AtlasSession::query`] syncs and answers one bounded [`AtlasQuery`].
//!
//! The session never writes to the workspace, never shares content with a
//! provider and is never reused across workspace identities: a scope from a
//! different workspace is refused.

use super::index::{IndexReport, SourceIndex, SourceIndexLimits};
use super::query::{run, AtlasQuery, AtlasQueryLimits, AtlasResult};
use super::SourceGraphError;
use crate::tools::{AuthorizedScope, Cancellation};

/// One workspace's source graph, kept current.
#[derive(Debug, Clone)]
pub struct AtlasSession {
    index: SourceIndex,
    /// The last index operation, for honest staleness notes.
    last: Option<IndexReport>,
}

impl AtlasSession {
    pub fn new(workspace_id: impl Into<String>) -> Self {
        Self {
            index: SourceIndex::new(workspace_id),
            last: None,
        }
    }

    pub fn workspace_id(&self) -> &str {
        self.index.workspace_id()
    }

    pub fn index(&self) -> &SourceIndex {
        &self.index
    }

    pub fn last_report(&self) -> Option<&IndexReport> {
        self.last.as_ref()
    }

    /// A compact line about the last index operation.
    pub fn summary(&self) -> String {
        match &self.last {
            Some(report) => report.summary(),
            None => String::from("not indexed yet"),
        }
    }

    fn check_workspace(&self, scope: &AuthorizedScope) -> Result<(), SourceGraphError> {
        if scope.workspace_id() != self.workspace_id() {
            return Err(SourceGraphError::Io {
                path: None,
                message: format!(
                    "the graph belongs to workspace {} but the scope is {}",
                    self.workspace_id(),
                    scope.workspace_id()
                ),
            });
        }
        Ok(())
    }

    /// Bring the index up to date with the workspace.
    pub fn sync(
        &mut self,
        scope: &AuthorizedScope,
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
    ) -> Result<IndexReport, SourceGraphError> {
        self.check_workspace(scope)?;
        let report = self.index.index_scope(scope, limits, cancel)?;
        self.last = Some(report.clone());
        Ok(report)
    }

    /// Re-index exactly the paths an approved write touched.
    pub fn refresh_paths(
        &mut self,
        scope: &AuthorizedScope,
        paths: &[String],
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
    ) -> Result<IndexReport, SourceGraphError> {
        self.check_workspace(scope)?;
        let report = self.index.update_paths(scope, paths, limits, cancel)?;
        self.last = Some(report.clone());
        Ok(report)
    }

    /// Sync and answer one query. The returned report describes the index
    /// operation that preceded the answer.
    pub fn query(
        &mut self,
        scope: &AuthorizedScope,
        query: &AtlasQuery,
        limits: &SourceIndexLimits,
        query_limits: &AtlasQueryLimits,
        cancel: &Cancellation,
    ) -> Result<(AtlasResult, IndexReport), SourceGraphError> {
        let report = self.sync(scope, limits, cancel)?;
        Ok((run(&self.index, query, query_limits), report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_belongs_to_one_workspace() {
        let session = AtlasSession::new("workspace-a");
        assert_eq!(session.workspace_id(), "workspace-a");
        assert_eq!(session.summary(), "not indexed yet");
        assert!(session.last_report().is_none());
    }
}
