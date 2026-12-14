//! Typed execution authorization.
//!
//! Separate decisions stay separate. Local project trust, provider
//! data-sharing consent, file modification approval and process execution
//! approval are four different questions with four different types; an
//! approved edit never authorizes a run. This module owns only the last one.
//!
//! An approval is bound to the exact request: workspace identity, source
//! snapshot identity, executable, arguments, working directory, environment
//! policy, resource limits, filesystem access, network policy, operation and
//! the approval's own generation. A grant for one request never authorizes
//! another - changing any bound fact turns it into an explicit mismatch.
//!
//! Model output is never an authority: a grant can only be produced by an
//! [`ExecutionAuthority`], which host code creates from an owner decision. No
//! type in this module can be parsed from text or built from a model reply.
//!
//! The decisions stay independent by construction - there is no conversion
//! from another approval:
//!
//! ```compile_fail
//! use recall::agent::consent::ApprovalDecision;
//! use recall::process_runtime::ExecutionGrant;
//! // A provider-sharing approval is not an execution approval.
//! let _: ExecutionGrant = ApprovalDecision::AllowOnce;
//! ```
//!
//! ```compile_fail
//! use recall::process_runtime::ExecutionGrant;
//! // No boolean is an authority either.
//! let _: ExecutionGrant = true;
//! ```
//!
//! A one-time approval cannot be copied into a second use - the grant is not
//! `Clone`:
//!
//! ```compile_fail
//! use recall::process_runtime::ExecutionGrant;
//! fn duplicate(grant: ExecutionGrant) -> (ExecutionGrant, ExecutionGrant) {
//!     (grant.clone(), grant)
//! }
//! ```

use crate::sha256::sha256_hex;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::sandbox::{IsolationPolicy, NetworkPolicy};
use super::{DisposableDir, ProcessLimits, ProcessSpec};

/// What a program is being run for. Bound into the approval: a build approval
/// never covers a test run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExecutionOperation {
    Build,
    Test,
    Lint,
    Format,
    TypeCheck,
    Other,
}

impl ExecutionOperation {
    pub fn label(self) -> &'static str {
        match self {
            ExecutionOperation::Build => "build",
            ExecutionOperation::Test => "test",
            ExecutionOperation::Lint => "lint",
            ExecutionOperation::Format => "format",
            ExecutionOperation::TypeCheck => "type-check",
            ExecutionOperation::Other => "other",
        }
    }
}

/// Which environment variables the child may receive, besides the runtime
/// allowlist.
///
/// Values can be secrets, so this type never prints them: `Debug` shows the
/// names, and the authorization binding stores only a digest per value.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvironmentPolicy {
    explicit: BTreeMap<String, String>,
}

impl EnvironmentPolicy {
    pub fn allowlist_only() -> Self {
        Self {
            explicit: BTreeMap::new(),
        }
    }

    pub fn with(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.explicit.insert(name.into(), value.into());
        self
    }

    /// Variable names, sorted. Values are deliberately not exposed.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.explicit.keys().map(String::as_str)
    }

    /// The values, for the spawn path only.
    pub fn values(&self) -> &BTreeMap<String, String> {
        &self.explicit
    }

    fn binding_text(&self) -> String {
        let mut text = String::from("allowlist");
        for (name, value) in &self.explicit {
            text.push(';');
            text.push_str(name);
            text.push('=');
            text.push_str(&sha256_hex(value.as_bytes()));
        }
        text
    }
}

impl fmt::Debug for EnvironmentPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvironmentPolicy")
            .field("names", &self.names().collect::<Vec<_>>())
            .finish()
    }
}

impl Default for EnvironmentPolicy {
    fn default() -> Self {
        Self::allowlist_only()
    }
}

/// How standard input is bound to an approval.
///
/// The bytes themselves are never stored here: only whether stdin is supplied,
/// its length and the SHA-256 of exactly those bytes. An approval for one input
/// therefore never authorizes another, and a receipt can commit to the binding
/// without persisting potentially sensitive data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdinBinding {
    present: bool,
    length: usize,
    digest: String,
}

impl StdinBinding {
    /// Bind the exact input a spec would write (or its absence).
    pub fn of(bytes: Option<&[u8]>) -> Self {
        match bytes {
            Some(bytes) => Self {
                present: true,
                length: bytes.len(),
                digest: sha256_hex(bytes),
            },
            None => Self {
                present: false,
                length: 0,
                digest: sha256_hex(b""),
            },
        }
    }

    pub fn is_present(&self) -> bool {
        self.present
    }

    pub fn length(&self) -> usize {
        self.length
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    fn binding_text(&self) -> String {
        format!("{}:{}:{}", self.present, self.length, self.digest)
    }
}

/// The immutable facts one execution approval is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRequest {
    workspace_id: String,
    snapshot_digest: String,
    executable: PathBuf,
    arguments: Vec<String>,
    working_directory: PathBuf,
    environment: EnvironmentPolicy,
    /// Digest of the effective child environment that was frozen before
    /// approval. `None` only for requests that never claim one.
    effective_environment: Option<String>,
    stdin: StdinBinding,
    limits: ProcessLimits,
    isolation: IsolationPolicy,
    operation: ExecutionOperation,
}

impl ExecutionRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace_id: impl Into<String>,
        snapshot_digest: impl Into<String>,
        executable: impl Into<PathBuf>,
        arguments: Vec<String>,
        working_directory: impl Into<PathBuf>,
        environment: EnvironmentPolicy,
        limits: ProcessLimits,
        isolation: IsolationPolicy,
        operation: ExecutionOperation,
    ) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            snapshot_digest: snapshot_digest.into(),
            executable: executable.into(),
            arguments,
            working_directory: working_directory.into(),
            environment,
            effective_environment: None,
            stdin: StdinBinding::of(None),
            limits,
            isolation,
            operation,
        }
    }

    /// Bind standard input by length and digest, never by content.
    pub fn with_stdin_bytes(mut self, stdin: Option<&[u8]>) -> Self {
        self.stdin = StdinBinding::of(stdin);
        self
    }

    /// Bind the effective environment the child will actually receive.
    pub fn with_effective_environment(mut self, digest: impl Into<String>) -> Self {
        self.effective_environment = Some(digest.into());
        self
    }

    /// Build a request that exactly describes `spec` running in
    /// `working_directory`, including the frozen effective environment and the
    /// stdin binding. This is the constructor a verification path should use:
    /// every fact the child will see is bound before the owner approves.
    pub fn for_spec(
        workspace_id: impl Into<String>,
        snapshot_digest: impl Into<String>,
        spec: &ProcessSpec,
        working_directory: &DisposableDir,
        operation: ExecutionOperation,
    ) -> Self {
        let mut environment = EnvironmentPolicy::allowlist_only();
        for (name, value) in spec.environment() {
            environment = environment.with(name.clone(), value.clone());
        }
        Self::new(
            workspace_id,
            snapshot_digest,
            spec.program().to_path_buf(),
            spec.arguments().to_vec(),
            working_directory.work().to_path_buf(),
            environment,
            spec.process_limits().clone(),
            spec.isolation_policy().clone(),
            operation,
        )
        .with_effective_environment(spec.effective_environment_digest())
        .with_stdin_bytes(spec.stdin_bytes())
    }

    pub fn stdin_binding(&self) -> &StdinBinding {
        &self.stdin
    }

    pub fn effective_environment_digest(&self) -> Option<&str> {
        self.effective_environment.as_deref()
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn snapshot_digest(&self) -> &str {
        &self.snapshot_digest
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    pub fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    pub fn operation(&self) -> ExecutionOperation {
        self.operation
    }

    pub fn limits(&self) -> &ProcessLimits {
        &self.limits
    }

    pub fn environment(&self) -> &EnvironmentPolicy {
        &self.environment
    }

    pub fn isolation(&self) -> &IsolationPolicy {
        &self.isolation
    }

    /// Length-prefixed argument encoding: no separator can be forged by an
    /// argument's own contents.
    fn arguments_text(&self) -> String {
        let mut text = String::new();
        for argument in &self.arguments {
            text.push_str(&format!("{}:", argument.len()));
            text.push_str(argument);
        }
        text
    }

    /// Every bound fact as its own digest, so a mismatch can name the fact
    /// that changed without storing any value in the grant.
    fn fields(&self) -> BTreeMap<&'static str, String> {
        let mut fields = BTreeMap::new();
        let mut add = |name: &'static str, value: String| {
            fields.insert(name, sha256_hex(value.as_bytes()));
        };
        add("workspace", self.workspace_id.clone());
        add("snapshot", self.snapshot_digest.clone());
        add("executable", self.executable.display().to_string());
        add("arguments", self.arguments_text());
        add(
            "working_directory",
            self.working_directory.display().to_string(),
        );
        add("environment", self.environment.binding_text());
        if let Some(effective) = &self.effective_environment {
            add("effective_environment", effective.clone());
        }
        add("stdin", self.stdin.binding_text());
        add("limits", self.limits.binding_text());
        add("filesystem", format!("{:?}", self.isolation.filesystem));
        add(
            "network",
            match self.isolation.network {
                NetworkPolicy::Inherit => String::from("inherit"),
                NetworkPolicy::Deny => String::from("deny"),
            },
        );
        add("operation", self.operation.label().to_string());
        fields
    }

    /// One digest over every bound fact. Two requests authorize each other
    /// only if their fingerprints are equal.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.fields())
    }
}

fn fingerprint(fields: &BTreeMap<&'static str, String>) -> String {
    let mut text = String::new();
    for (name, digest) in fields {
        text.push_str(name);
        text.push('=');
        text.push_str(digest);
        text.push('\n');
    }
    sha256_hex(text.as_bytes())
}

/// How long an approval lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalScope {
    /// One execution, consumed by the first authorization.
    Once,
    /// Every execution of the exact same request until revoked.
    Session,
}

impl ApprovalScope {
    pub fn label(self) -> &'static str {
        match self {
            ApprovalScope::Once => "once",
            ApprovalScope::Session => "session",
        }
    }
}

/// The owner's answer to one execution approval prompt.
///
/// Deliberately not `Clone`: a one-time approval is consumed by its first
/// use, and a copy would be a second use.
#[derive(Debug, PartialEq, Eq)]
pub struct ExecutionGrant {
    id: String,
    scope: ApprovalScope,
    epoch: u64,
    fingerprint: String,
    fields: BTreeMap<&'static str, String>,
    consumed: bool,
}

impl ExecutionGrant {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn scope(&self) -> ApprovalScope {
        self.scope
    }

    fn matches_fields(&self, request: &ExecutionRequest) -> Option<&'static str> {
        let fields = request.fields();
        for (name, digest) in &fields {
            match self.fields.get(name) {
                Some(expected) if expected == digest => {}
                _ => return Some(name),
            }
        }
        if fields.len() != self.fields.len() {
            return Some("fingerprint");
        }
        None
    }
}

/// Why an execution was not authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenialReason {
    /// No approval exists for this execution.
    NoGrant,
    /// The approval was for a different request (the named fact changed).
    Mismatch { field: &'static str },
    /// A revocation happened after the approval was given.
    Revoked,
    /// A one-time approval was already used.
    AlreadyUsed,
    /// A session approval is no longer the current one.
    Stale,
}

impl DenialReason {
    pub fn label(self) -> String {
        match self {
            DenialReason::NoGrant => String::from("no approval"),
            DenialReason::Mismatch { field } => format!("approval mismatch on {field}"),
            DenialReason::Revoked => String::from("approval revoked"),
            DenialReason::AlreadyUsed => String::from("approval already used"),
            DenialReason::Stale => String::from("approval is stale"),
        }
    }
}

/// The owner's answer to an execution approval prompt, before it becomes a
/// grant. `Deny` is explicit even though it stores nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

impl ExecutionDecision {
    pub fn label(self) -> &'static str {
        match self {
            ExecutionDecision::AllowOnce => "allow once",
            ExecutionDecision::AllowSession => "allow for session",
            ExecutionDecision::Deny => "deny",
        }
    }
}

/// The result of asking the authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationOutcome {
    Authorized(AuthorizedExecution),
    Denied(DenialReason),
}

impl AuthorizationOutcome {
    pub fn is_authorized(&self) -> bool {
        matches!(self, AuthorizationOutcome::Authorized(_))
    }

    /// The proof token for an authorized execution.
    pub fn into_authorized(self) -> Option<AuthorizedExecution> {
        match self {
            AuthorizationOutcome::Authorized(authorized) => Some(authorized),
            AuthorizationOutcome::Denied(_) => None,
        }
    }
}

/// Proof that one exact request was authorized. It can only be produced by
/// [`ExecutionAuthority`], and it carries no permission of its own beyond the
/// request it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedExecution {
    grant_id: String,
    scope: ApprovalScope,
    fingerprint: String,
}

impl AuthorizedExecution {
    pub fn grant_id(&self) -> &str {
        &self.grant_id
    }

    pub fn scope(&self) -> ApprovalScope {
        self.scope
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// What a receipt records about approval. Never a path, an argument or a
/// secret: the grant id is an opaque identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalEvidence {
    /// The host already trusted this program; no execution approval applied.
    HostTrusted,
    /// The execution was authorized by an owner decision.
    Authorized {
        grant_id: String,
        scope: ApprovalScope,
    },
}

impl ApprovalEvidence {
    pub fn label(&self) -> String {
        match self {
            ApprovalEvidence::HostTrusted => String::from("host-trusted"),
            ApprovalEvidence::Authorized { grant_id, scope } => {
                format!("authorized {grant_id} ({})", scope.label())
            }
        }
    }
}

/// Shared, revocable execution authority.
///
/// Clones share the same state, so a revocation is visible to every holder
/// immediately. Grants carry the epoch they were issued under; a revocation
/// increments it and invalidates even unconsumed one-time grants.
#[derive(Clone)]
pub struct ExecutionAuthority {
    inner: Arc<AuthorityState>,
}

struct AuthorityState {
    epoch: AtomicU64,
    /// The current session approval: its identity and the request it covers.
    session: Mutex<Option<(String, String)>>,
}

impl ExecutionAuthority {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AuthorityState {
                epoch: AtomicU64::new(0),
                session: Mutex::new(None),
            }),
        }
    }

    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::SeqCst)
    }

    fn grant(&self, request: &ExecutionRequest, scope: ApprovalScope) -> ExecutionGrant {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        ExecutionGrant {
            id: format!("exec-approval-{counter}"),
            scope,
            epoch: self.epoch(),
            fingerprint: request.fingerprint(),
            fields: request.fields(),
            consumed: false,
        }
    }

    /// The owner approved one execution of this exact request.
    pub fn approve_once(&self, request: &ExecutionRequest) -> ExecutionGrant {
        self.grant(request, ApprovalScope::Once)
    }

    /// The owner approved every execution of this exact request for the
    /// session. It replaces any previous session approval.
    pub fn approve_session(&self, request: &ExecutionRequest) -> ExecutionGrant {
        let grant = self.grant(request, ApprovalScope::Session);
        *self
            .inner
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((grant.id.clone(), grant.fingerprint.clone()));
        grant
    }

    /// Apply the owner's answer. `Deny` returns no grant, so nothing is
    /// authorized afterwards.
    pub fn decide(
        &self,
        request: &ExecutionRequest,
        decision: ExecutionDecision,
    ) -> Option<ExecutionGrant> {
        match decision {
            ExecutionDecision::AllowOnce => Some(self.approve_once(request)),
            ExecutionDecision::AllowSession => Some(self.approve_session(request)),
            ExecutionDecision::Deny => None,
        }
    }

    /// Withdraw every approval, session or pending, for every holder.
    pub fn revoke(&self) {
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        *self
            .inner
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    /// Whether a session approval exists for this exact request right now.
    pub fn session_authorized(&self, request: &ExecutionRequest) -> bool {
        let session = self
            .inner
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match session.as_ref() {
            Some((_, fingerprint)) => *fingerprint == request.fingerprint(),
            None => false,
        }
    }

    /// Check an approval against the request it must cover.
    ///
    /// Missing, stale, revoked, mismatched or already-used approvals are
    /// denied with a reason; only an exact, current, unconsumed approval is
    /// authorized.
    pub fn authorize(
        &self,
        request: &ExecutionRequest,
        grant: Option<&mut ExecutionGrant>,
    ) -> AuthorizationOutcome {
        let Some(grant) = grant else {
            return AuthorizationOutcome::Denied(DenialReason::NoGrant);
        };
        if let Some(field) = grant.matches_fields(request) {
            return AuthorizationOutcome::Denied(DenialReason::Mismatch { field });
        }
        if grant.fingerprint != request.fingerprint() {
            return AuthorizationOutcome::Denied(DenialReason::Mismatch {
                field: "fingerprint",
            });
        }
        if grant.epoch != self.epoch() {
            return AuthorizationOutcome::Denied(DenialReason::Revoked);
        }
        match grant.scope {
            ApprovalScope::Once => {
                if grant.consumed {
                    return AuthorizationOutcome::Denied(DenialReason::AlreadyUsed);
                }
                grant.consumed = true;
            }
            ApprovalScope::Session => {
                let current = self
                    .inner
                    .session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                match current {
                    Some((id, fingerprint))
                        if id == grant.id && fingerprint == grant.fingerprint => {}
                    Some(_) => return AuthorizationOutcome::Denied(DenialReason::Stale),
                    None => return AuthorizationOutcome::Denied(DenialReason::Revoked),
                }
            }
        }
        AuthorizationOutcome::Authorized(AuthorizedExecution {
            grant_id: grant.id.clone(),
            scope: grant.scope,
            fingerprint: grant.fingerprint.clone(),
        })
    }
}

impl Default for ExecutionAuthority {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ExecutionAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutionAuthority")
            .field("epoch", &self.epoch())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn request(workspace: &str, argument: &str) -> ExecutionRequest {
        ExecutionRequest::new(
            workspace,
            "snapshot-abc",
            PathBuf::from("C:/tools/rustc.exe"),
            vec![String::from("--check"), argument.to_string()],
            PathBuf::from("C:/work/verify-1"),
            EnvironmentPolicy::allowlist_only().with("CARGO_HOME", "C:/tools/cargo"),
            ProcessLimits::defaults()
                .with_timeout(Duration::from_secs(30))
                .with_max_processes(8),
            IsolationPolicy::confined(),
            ExecutionOperation::Build,
        )
    }

    #[test]
    fn a_once_grant_authorizes_exactly_its_request_once() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_once(&request);
        let outcome = authority.authorize(&request, Some(&mut grant));
        assert!(outcome.is_authorized(), "{outcome:?}");
        let authorized = outcome.into_authorized().unwrap();
        assert_eq!(authorized.scope(), ApprovalScope::Once);
        assert_eq!(authorized.grant_id(), grant.id());
        // The second attempt is a denial, not a silent repeat.
        assert_eq!(
            authority.authorize(&request, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::AlreadyUsed)
        );
    }

    #[test]
    fn an_explicit_denial_authorizes_nothing() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        let grant = authority.decide(&request, ExecutionDecision::Deny);
        assert!(grant.is_none());
        assert_eq!(
            authority.authorize(&request, None),
            AuthorizationOutcome::Denied(DenialReason::NoGrant)
        );
    }

    #[test]
    fn no_grant_is_a_denial() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        assert_eq!(
            authority.authorize(&request, None),
            AuthorizationOutcome::Denied(DenialReason::NoGrant)
        );
    }

    #[test]
    fn a_changed_fact_is_named_by_the_mismatch() {
        let authority = ExecutionAuthority::new();
        let approved = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_once(&approved);
        let changed = request("project-1", "src/main.rs");
        assert_eq!(
            authority.authorize(&changed, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Mismatch { field: "arguments" })
        );
        // A different workspace is a different request.
        let mut grant = authority.approve_once(&approved);
        let other_workspace = request("project-2", "src/lib.rs");
        assert_eq!(
            authority.authorize(&other_workspace, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Mismatch { field: "workspace" })
        );
        // A different snapshot is too, even with identical code paths.
        let mut grant = authority.approve_once(&approved);
        let mut moved = approved.clone();
        moved.snapshot_digest = String::from("snapshot-def");
        assert_eq!(
            authority.authorize(&moved, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Mismatch { field: "snapshot" })
        );
    }

    #[test]
    fn every_bound_fact_changes_the_fingerprint() {
        let base = request("project-1", "src/lib.rs");
        let mut variants = Vec::new();
        let mut changed = base.clone();
        changed.executable = PathBuf::from("C:/tools/other.exe");
        variants.push(changed);
        let mut changed = base.clone();
        changed.working_directory = PathBuf::from("C:/work/verify-2");
        variants.push(changed);
        let mut changed = base.clone();
        changed.environment = EnvironmentPolicy::allowlist_only();
        variants.push(changed);
        let mut changed = base.clone();
        changed.limits = ProcessLimits::defaults();
        variants.push(changed);
        let mut changed = base.clone();
        changed.isolation.network = NetworkPolicy::Inherit;
        variants.push(changed);
        let mut changed = base.clone();
        changed.operation = ExecutionOperation::Test;
        variants.push(changed);
        let changed = base.clone().with_stdin_bytes(Some(b"input"));
        variants.push(changed);
        let changed = base
            .clone()
            .with_effective_environment("effective-environment-digest");
        variants.push(changed);
        for variant in variants {
            assert_ne!(base.fingerprint(), variant.fingerprint());
        }
        // The same facts produce the same fingerprint.
        assert_eq!(
            base.fingerprint(),
            request("project-1", "src/lib.rs").fingerprint()
        );
    }

    #[test]
    fn a_session_grant_repeats_until_revoked() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_session(&request);
        assert!(authority.session_authorized(&request));
        for _ in 0..3 {
            assert!(authority
                .authorize(&request, Some(&mut grant))
                .is_authorized());
        }
        authority.revoke();
        assert!(!authority.session_authorized(&request));
        assert_eq!(
            authority.authorize(&request, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Revoked)
        );
    }

    #[test]
    fn revocation_invalidates_pending_once_grants() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_once(&request);
        authority.revoke();
        assert_eq!(
            authority.authorize(&request, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Revoked)
        );
    }

    #[test]
    fn a_session_grant_does_not_cover_a_different_request() {
        let authority = ExecutionAuthority::new();
        let approved = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_session(&approved);
        let changed = request("project-1", "src/other.rs");
        assert_eq!(
            authority.authorize(&changed, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Mismatch { field: "arguments" })
        );
    }

    #[test]
    fn a_replaced_session_grant_is_stale() {
        let authority = ExecutionAuthority::new();
        let request = request("project-1", "src/lib.rs");
        let mut first = authority.approve_session(&request);
        let _second = authority.approve_session(&request);
        assert_eq!(
            authority.authorize(&request, Some(&mut first)),
            AuthorizationOutcome::Denied(DenialReason::Stale)
        );
    }

    #[test]
    fn the_authority_is_shared_between_clones() {
        let authority = ExecutionAuthority::new();
        let other = authority.clone();
        let request = request("project-1", "src/lib.rs");
        let mut grant = authority.approve_session(&request);
        assert!(other.session_authorized(&request));
        other.revoke();
        assert_eq!(
            authority.authorize(&request, Some(&mut grant)),
            AuthorizationOutcome::Denied(DenialReason::Revoked)
        );
    }

    #[test]
    fn environment_values_never_appear_in_debug_or_binding() {
        let policy = EnvironmentPolicy::allowlist_only().with("API_TOKEN", "super-secret-value");
        let debug = format!("{policy:?}");
        assert!(debug.contains("API_TOKEN"));
        assert!(!debug.contains("super-secret-value"));
        let text = policy.binding_text();
        assert!(text.contains("API_TOKEN"));
        assert!(!text.contains("super-secret-value"));
        let authority = ExecutionAuthority::new();
        let mut grant = authority.approve_once(&request("project-1", "src/lib.rs"));
        let debug = format!("{grant:?}");
        assert!(!debug.contains("C:/tools/rustc.exe"), "{debug}");
        // Consume so the borrow checker sees the mutable use.
        let _ = authority.authorize(&request("project-1", "src/lib.rs"), Some(&mut grant));
    }
}
