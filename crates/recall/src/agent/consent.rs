//! Provider-bound project data consent.
//!
//! Local filesystem trust (PR #23) and permission to send selected project
//! content to a remote model are two different decisions. This module owns
//! the second one: a shared, revocable session state plus a per-run grant.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Shared session consent. The terminal and any run hold the same value, so
/// revocation takes effect immediately at the next checkpoint.
#[derive(Clone)]
pub struct ProviderConsent {
    session: Arc<AtomicBool>,
    /// Incremented on every revocation. A run remembers the epoch it was
    /// granted under; a later revocation invalidates even a one-off grant.
    epoch: Arc<AtomicU64>,
}

impl ProviderConsent {
    pub fn new() -> Self {
        Self {
            session: Arc::new(AtomicBool::new(false)),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn session_granted(&self) -> bool {
        self.session.load(Ordering::SeqCst)
    }

    pub fn grant_session(&self) {
        self.session.store(true, Ordering::SeqCst);
    }

    /// Withdraw any consent, session or per-run, for every holder.
    pub fn revoke(&self) {
        self.session.store(false, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub fn label(&self) -> &'static str {
        if self.session_granted() {
            "allowed for this session"
        } else {
            "not authorized"
        }
    }
}

impl Default for ProviderConsent {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for ProviderConsent {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.session, &other.session) && Arc::ptr_eq(&self.epoch, &other.epoch)
    }
}

impl Eq for ProviderConsent {}

impl fmt::Debug for ProviderConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConsent")
            .field("session_granted", &self.session_granted())
            .field("epoch", &self.epoch())
            .finish()
    }
}

/// One run's view of consent. `granted` is local (a one-off approval or a
/// session grant at start); `epoch` binds it to a revocation generation.
#[derive(Debug, Clone)]
pub struct RunConsent {
    shared: ProviderConsent,
    granted: bool,
    epoch_at_grant: Option<u64>,
}

impl RunConsent {
    pub fn new(shared: &ProviderConsent) -> Self {
        let granted = shared.session_granted();
        let epoch_at_grant = granted.then(|| shared.epoch());
        Self {
            shared: shared.clone(),
            granted,
            epoch_at_grant,
        }
    }

    /// One-off approval: this run only, and not written to the session.
    pub fn grant_once(&mut self) {
        self.granted = true;
        self.epoch_at_grant = Some(self.shared.epoch());
    }

    /// Session-wide approval: shared with every later run.
    pub fn grant_session(&mut self) {
        self.shared.grant_session();
        self.granted = true;
        self.epoch_at_grant = Some(self.shared.epoch());
    }

    pub fn deny(&mut self) {
        self.granted = false;
    }

    /// Whether project content may be transmitted right now. Revocation
    /// after the grant makes this false even for a one-off approval.
    pub fn is_authorized(&self) -> bool {
        self.granted && self.epoch_at_grant == Some(self.shared.epoch())
    }

    /// True when consent existed and was revoked mid-run.
    pub fn was_revoked(&self) -> bool {
        self.granted && self.epoch_at_grant != Some(self.shared.epoch())
    }
}

/// What the user is approving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// Workspace display name.
    pub workspace: String,
    /// Canonical workspace root, shown to the owner before sharing. This is
    /// display-only: it is never part of a provider request.
    pub root: Option<String>,
    /// Provider name, e.g. `SubQ Savant 1.4`.
    pub provider: String,
    /// Host that will receive the data.
    pub host: String,
    /// The first operation the model asked for.
    pub first_operation: String,
    /// Kinds of data that may be transmitted.
    pub data_summary: Vec<String>,
    /// What is never sent.
    pub never_sent: Vec<String>,
}

impl ApprovalRequest {
    pub fn new(workspace: &str, provider: &str, host: &str, first_operation: &str) -> Self {
        Self {
            workspace: workspace.to_string(),
            root: None,
            provider: provider.to_string(),
            host: host.to_string(),
            first_operation: first_operation.to_string(),
            data_summary: vec![
                String::from(
                    "source excerpts and workspace-relative paths selected by the tools (list, search, read)",
                ),
                String::from("bounded tool status: counts, truncation, content digests"),
            ],
            never_sent: vec![
                String::from("excluded files: credentials, .env files, keys, Recall runtime data"),
                String::from("absolute host paths, your credential, or anything outside the workspace"),
            ],
        }
    }

    /// Name the actual folder whose content could be shared, so the owner
    /// approves a path, not just a display name.
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// Compact lines for the approval overlay.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("workspace  {}", self.workspace)];
        if let Some(root) = &self.root {
            lines.push(format!("folder     {root}"));
        }
        lines.push(format!("provider   {} ({})", self.provider, self.host));
        lines.push(format!("requested  {}", self.first_operation));
        lines.push(String::from("may send:"));
        for item in &self.data_summary {
            lines.push(format!("  · {item}"));
        }
        lines.push(String::from("never sent:"));
        for item in &self.never_sent {
            lines.push(format!("  · {item}"));
        }
        lines
    }
}

/// The user's answer to an approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

impl ApprovalDecision {
    pub fn options() -> [(&'static str, ApprovalDecision); 3] {
        [
            ("Allow once", ApprovalDecision::AllowOnce),
            ("Allow for session", ApprovalDecision::AllowSession),
            ("Deny", ApprovalDecision::Deny),
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            ApprovalDecision::AllowOnce => "allowed once",
            ApprovalDecision::AllowSession => "allowed for session",
            ApprovalDecision::Deny => "denied",
        }
    }
}

/// Where an approval comes from: the terminal channel, or a scripted queue in
/// tests. Awaiting is asynchronous so the run stays cancellable.
pub enum ApprovalGate {
    Scripted(std::collections::VecDeque<ApprovalDecision>),
    Channel(tokio::sync::oneshot::Receiver<ApprovalDecision>),
}

impl fmt::Debug for ApprovalGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApprovalGate::Scripted(queue) => f.debug_tuple("Scripted").field(queue).finish(),
            ApprovalGate::Channel(_) => f.write_str("Channel(..)"),
        }
    }
}

impl ApprovalGate {
    pub async fn ask(&mut self, _request: &ApprovalRequest) -> ApprovalDecision {
        match self {
            ApprovalGate::Scripted(queue) => queue.pop_front().unwrap_or(ApprovalDecision::Deny),
            ApprovalGate::Channel(receiver) => {
                // The receiver answers exactly one question per run.
                match std::mem::replace(receiver, {
                    let (_, empty) = tokio::sync::oneshot::channel();
                    empty
                })
                .await
                {
                    Ok(decision) => decision,
                    // A dropped sender (closed prompt, quit) is a denial.
                    Err(_) => ApprovalDecision::Deny,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_consent_is_shared_and_revocable() {
        let consent = ProviderConsent::new();
        assert!(!consent.session_granted());
        let other = consent.clone();
        consent.grant_session();
        assert!(other.session_granted(), "same shared state");
        other.revoke();
        assert!(!consent.session_granted());
    }

    #[test]
    fn a_one_off_grant_does_not_survive_revocation() {
        let consent = ProviderConsent::new();
        let mut run = RunConsent::new(&consent);
        assert!(!run.is_authorized());
        run.grant_once();
        assert!(run.is_authorized());
        assert!(!consent.session_granted(), "not promoted to the session");
        consent.revoke();
        assert!(!run.is_authorized());
        assert!(run.was_revoked());
    }

    #[test]
    fn a_revoked_session_grant_stops_a_running_agent() {
        let consent = ProviderConsent::new();
        consent.grant_session();
        let mut run = RunConsent::new(&consent);
        assert!(run.is_authorized());
        consent.revoke();
        assert!(!run.is_authorized(), "revocation wins mid-run");
        run.grant_session();
        assert!(run.is_authorized(), "a fresh grant after revocation works");
    }

    #[test]
    fn denial_is_not_authorization() {
        let consent = ProviderConsent::new();
        let mut run = RunConsent::new(&consent);
        run.deny();
        assert!(!run.is_authorized());
    }

    #[test]
    fn approval_request_names_the_workspace_provider_and_boundaries() {
        let request = ApprovalRequest::new(
            "recall",
            "SubQ Savant 1.4",
            "api.subq.ai",
            "searching for \"x\"",
        );
        let text = request.lines().join("\n");
        assert!(text.contains("recall"));
        assert!(text.contains("api.subq.ai"));
        assert!(text.contains("never sent"));
        assert!(!text.contains("C:\\"));
    }

    #[tokio::test]
    async fn scripted_gates_answer_in_order_and_default_to_deny() {
        let mut gate = ApprovalGate::Scripted(
            vec![ApprovalDecision::AllowOnce, ApprovalDecision::Deny].into(),
        );
        let request = ApprovalRequest::new("w", "p", "h", "op");
        assert_eq!(gate.ask(&request).await, ApprovalDecision::AllowOnce);
        assert_eq!(gate.ask(&request).await, ApprovalDecision::Deny);
        assert_eq!(gate.ask(&request).await, ApprovalDecision::Deny);
    }

    #[tokio::test]
    async fn a_channel_gate_receives_the_terminal_answer() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut gate = ApprovalGate::Channel(receiver);
        let request = ApprovalRequest::new("w", "p", "h", "op");
        sender.send(ApprovalDecision::AllowSession).unwrap();
        assert_eq!(gate.ask(&request).await, ApprovalDecision::AllowSession);
        // A second ask on the same gate is a denial, never a hang.
        assert_eq!(gate.ask(&request).await, ApprovalDecision::Deny);
    }
}
