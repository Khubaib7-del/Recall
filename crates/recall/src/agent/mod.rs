//! Engine-owned, provider-neutral agent execution loop.
//!
//! One run turns a natural-language question into a sequence of bounded model
//! decisions and authorized read-only tool executions, then a typed answer.
//! The loop lives in the engine, never in the terminal: clients consume
//! [`AgentEvent`]s and render them. Providers are adapters behind
//! [`AgentTransport`]; their capabilities decide the decision protocol and the
//! context budget, never the shape of this runtime.

pub mod atlas;
pub mod capabilities;
pub mod consent;
pub mod context;
pub mod decision;
pub mod evidence;
pub mod patch_review;
pub mod protocol;
pub mod repair;

#[cfg(test)]
mod loop_tests;

use crate::provider::{ProviderError, Usage};
use crate::tools::edit::PatchReviewAnswer;
use crate::tools::{
    edit, new_operation_id, AuthorizedScope, Cancellation, ToolFailure, ToolOutcome, ToolStatus,
};
use crate::verification::{
    IsolationGate, IsolationMode, SnapshotLimits, StageResult, UnconfinedOptIn,
    VerificationApproval, VerificationCapability, VerificationError, VerificationFailureKind,
    VerificationGate, VerificationOutcome, VerificationProfile, VerificationReport,
    VerificationSession, VerificationStageEvent,
};
use capabilities::ProviderProfile;
use consent::{ApprovalDecision, ApprovalGate, ApprovalRequest, ProviderConsent, RunConsent};
use context::{AgentMessage, Conversation};
use decision::{
    resolve_answer, validate_calls, AgentAnswer, AgentToolCall, AnswerKind, RawToolCall,
};
use evidence::{is_authorization_failure, Observation};
use patch_review::{
    FinalGate, FinalReviewAnswer, FinalReviewContext, FinalReviewRequest, PatchGate,
    PatchReviewRequest,
};
use repair::{
    check_revision, RepairCoordinator, RepairCost, RepairDecision, RepairLimits, RepairStop,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio::sync::watch;

/// Default host-owned limits. Every one is explicit and configurable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLimits {
    /// Filesystem tool executions per run.
    pub max_tool_calls: usize,
    /// Provider requests per run, including repairs.
    pub max_requests: usize,
    /// Schema-repair turns per run.
    pub max_repairs: usize,
    /// Total observation bytes placed in the conversation.
    pub max_observation_bytes: u64,
    /// One observation's maximum bytes.
    pub max_observation_bytes_per_tool: u64,
    /// Request context budget in bytes.
    pub max_context_bytes: u64,
    /// Space kept for the model's answer.
    pub reserved_answer_bytes: u64,
    /// Overall run deadline.
    pub deadline: Option<Duration>,
    /// Bounded autonomous code repair (separate from protocol repairs).
    pub repair: RepairLimits,
}

impl AgentLimits {
    pub fn defaults() -> Self {
        Self {
            max_tool_calls: 10,
            max_requests: 12,
            max_repairs: 2,
            max_observation_bytes: 256 * 1024,
            max_observation_bytes_per_tool: 48 * 1024,
            max_context_bytes: 192 * 1024,
            reserved_answer_bytes: 16 * 1024,
            deadline: Some(Duration::from_secs(180)),
            repair: RepairLimits::defaults(),
        }
    }

    /// A tight envelope for tests and small providers.
    pub fn compact() -> Self {
        Self {
            max_tool_calls: 4,
            max_requests: 5,
            max_repairs: 1,
            max_observation_bytes: 16 * 1024,
            max_observation_bytes_per_tool: 8 * 1024,
            max_context_bytes: 64 * 1024,
            reserved_answer_bytes: 4 * 1024,
            deadline: Some(Duration::from_secs(30)),
            repair: RepairLimits {
                max_revisions: 1,
                ..RepairLimits::defaults()
            },
        }
    }
}

/// Lifecycle of one run, shared by every client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Idle,
    Preparing,
    WaitingForProvider,
    ReceivingDecision,
    AwaitingAuthorization,
    /// A prepared edit proposal waits for the owner's per-patch decision.
    AwaitingPatchReview,
    /// Verification finished; the owner is deciding whether to write the
    /// exact verified bytes.
    AwaitingFinalReview,
    /// The owner is deciding whether one verification program may run.
    AwaitingExecutionApproval,
    /// The owner is deciding whether unconfined execution is acceptable.
    AwaitingIsolationOptIn,
    /// A verification snapshot is being built, compiled or tested.
    Verifying,
    /// The approved changes are being written to the workspace.
    ApplyingChanges,
    ExecutingTool,
    ReceivingObservation,
    GeneratingAnswer,
    Completed,
    Cancelled,
    Failed,
    BudgetExhausted,
}

impl AgentState {
    pub fn label(self) -> &'static str {
        match self {
            AgentState::Idle => "idle",
            AgentState::Preparing => "preparing",
            AgentState::WaitingForProvider => "waiting for provider",
            AgentState::ReceivingDecision => "receiving decision",
            AgentState::AwaitingAuthorization => "awaiting authorization",
            AgentState::AwaitingPatchReview => "awaiting patch review",
            AgentState::AwaitingFinalReview => "awaiting final review",
            AgentState::AwaitingExecutionApproval => "awaiting execution approval",
            AgentState::AwaitingIsolationOptIn => "awaiting isolation decision",
            AgentState::Verifying => "verifying",
            AgentState::ApplyingChanges => "applying changes",
            AgentState::ExecutingTool => "executing tool",
            AgentState::ReceivingObservation => "receiving observation",
            AgentState::GeneratingAnswer => "generating answer",
            AgentState::Completed => "completed",
            AgentState::Cancelled => "cancelled",
            AgentState::Failed => "failed",
            AgentState::BudgetExhausted => "budget exhausted",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            AgentState::Completed
                | AgentState::Cancelled
                | AgentState::Failed
                | AgentState::BudgetExhausted
        )
    }
}

/// Why a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStopReason {
    Completed,
    Cancelled,
    Failed(String),
    BudgetExhausted(String),
    ProviderAccessDenied,
    ProviderAccessRevoked,
    NoProgress(String),
}

/// A measured progress snapshot for the client's activity line.
///
/// Only facts the engine actually knows: how many provider requests were
/// attempted, the remaining run deadline and the last real step. It is never
/// an estimate of completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressUpdate {
    /// Provider requests attempted so far in this run (1 while the first is in flight).
    pub request: usize,
    /// Milliseconds left before the run deadline, when one exists.
    pub remaining_ms: Option<u64>,
    /// The last actual step, in plain words.
    pub detail: String,
}

impl AgentStopReason {
    pub fn label(&self) -> &'static str {
        match self {
            AgentStopReason::Completed => "completed",
            AgentStopReason::Cancelled => "cancelled",
            AgentStopReason::Failed(_) => "failed",
            AgentStopReason::BudgetExhausted(_) => "budget exhausted",
            AgentStopReason::ProviderAccessDenied => "provider access denied",
            AgentStopReason::ProviderAccessRevoked => "provider access revoked",
            AgentStopReason::NoProgress(_) => "no progress",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            AgentStopReason::Failed(detail)
            | AgentStopReason::BudgetExhausted(detail)
            | AgentStopReason::NoProgress(detail) => Some(detail),
            _ => None,
        }
    }
}

/// Measured facts for one provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestStat {
    pub elapsed_ms: u64,
    pub usage: Usage,
}

/// Measured run facts. No content, no credentials, no invented values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentStats {
    /// Provider request attempts, including repairs and failures.
    pub requests: usize,
    pub tool_calls: usize,
    pub repairs: usize,
    /// Revised edit proposals requested after an actionable verification failure.
    pub repair_revisions: usize,
    pub observation_bytes: u64,
    pub duplicate_calls: usize,
    /// Cumulative provider-reported usage (unmeasured fields stay `None`).
    pub usage: Usage,
    /// Wall-clock duration of the whole run.
    pub total_ms: u64,
    /// Time spent awaiting provider responses.
    pub provider_ms: u64,
    /// Time spent executing project tools.
    pub tool_ms: u64,
    /// Time spent in read tools (a subset of `tool_ms`).
    pub read_ms: u64,
    /// Time spent preparing/reviewing edit proposals (a subset of `tool_ms`,
    /// including the verification that runs inside the edit flow).
    pub edit_ms: u64,
    /// Time spent waiting for the user's consent decision.
    pub approval_ms: u64,
    /// Time spent waiting for the user's patch review decisions.
    pub review_ms: u64,
    /// One entry per successful provider response, in order.
    pub per_request: Vec<RequestStat>,
}

impl AgentStats {
    pub fn summary(&self) -> String {
        let mut parts = vec![
            format!("{} request(s)", self.requests),
            format!("{} tool call(s)", self.tool_calls),
        ];
        if self.repairs > 0 {
            parts.push(format!("{} repair turn(s)", self.repairs));
        }
        if self.repair_revisions > 0 {
            parts.push(format!("{} code repair(s)", self.repair_revisions));
        }
        if let Some(prompt) = self.usage.prompt_tokens {
            parts.push(format!("{prompt} prompt tokens"));
        }
        if let Some(completion) = self.usage.completion_tokens {
            parts.push(format!("{completion} completion tokens"));
        }
        parts.join(" · ")
    }

    /// Compact timing line for the terminal activity group. Only measured
    /// durations appear; a provider that reports no usage shows "unmeasured".
    pub fn telemetry_line(&self) -> String {
        let mut parts = vec![
            format!("{:.1}s total", self.total_ms as f64 / 1000.0),
            format!("{} request(s)", self.requests),
            format!("provider {:.1}s", self.provider_ms as f64 / 1000.0),
            format!("tools {:.1}s", self.tool_ms as f64 / 1000.0),
        ];
        if self.read_ms > 0 {
            parts.push(format!("read {:.1}s", self.read_ms as f64 / 1000.0));
        }
        if self.edit_ms > 0 {
            parts.push(format!("edit {:.1}s", self.edit_ms as f64 / 1000.0));
        }
        if self.approval_ms > 0 {
            parts.push(format!("approval {:.1}s", self.approval_ms as f64 / 1000.0));
        }
        if self.review_ms > 0 {
            parts.push(format!("review {:.1}s", self.review_ms as f64 / 1000.0));
        }
        if self.usage.prompt_tokens.is_some() || self.usage.completion_tokens.is_some() {
            let in_tokens = self
                .usage
                .prompt_tokens
                .map(|value| value.to_string())
                .unwrap_or_else(|| String::from("?"));
            let out_tokens = self
                .usage
                .completion_tokens
                .map(|value| value.to_string())
                .unwrap_or_else(|| String::from("?"));
            parts.push(format!("in {in_tokens} / out {out_tokens}"));
            if let Some(cached) = self.usage.cached_tokens {
                parts.push(format!("cached {cached}"));
            }
        } else {
            parts.push(String::from("usage unmeasured"));
        }
        parts.join(" · ")
    }
}

/// What the task achieved, separately from whether the model's turn closed.
///
/// `AgentState::Completed` means the run ended normally; it does not mean the
/// requested work happened. This is derived from actual tool, application and
/// verification evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskOutcome {
    /// The requested work is evidenced (a change was applied, or a question answered).
    Completed,
    /// Some patches were applied and others were rejected or failed.
    PartiallyCompleted,
    /// Nothing was applied because an approval, consent or policy refused it.
    Blocked,
    /// The run ended with a question that needs the owner's input.
    AwaitingInput,
    /// The run itself failed.
    Failed,
    /// Changes were requested but the run ended without proposing any.
    NoChanges,
    /// Changes were proposed but verification never passed.
    VerificationFailed,
    /// The run hit a hard budget before the task was finished; any answer is
    /// explicitly partial.
    Exhausted,
    /// The owner cancelled.
    Cancelled,
}

impl TaskOutcome {
    pub fn label(self) -> &'static str {
        match self {
            TaskOutcome::Completed => "task completed",
            TaskOutcome::PartiallyCompleted => "task partially completed",
            TaskOutcome::Blocked => "task blocked",
            TaskOutcome::AwaitingInput => "awaiting your input",
            TaskOutcome::Failed => "task failed",
            TaskOutcome::NoChanges => "no changes made",
            TaskOutcome::VerificationFailed => "verification failed",
            TaskOutcome::Exhausted => "task incomplete (budget exhausted)",
            TaskOutcome::Cancelled => "task cancelled",
        }
    }

    pub fn is_success(self) -> bool {
        self == TaskOutcome::Completed
    }
}

/// Derive the task outcome from the measured evidence, never from the model's
/// claim that it finished.
fn derive_task_outcome(
    stop: &AgentStopReason,
    answer: Option<&AgentAnswer>,
    observations: &[Observation],
    last_verification: Option<VerificationOutcome>,
    edit_intent: EditIntent,
) -> TaskOutcome {
    match stop {
        AgentStopReason::Cancelled => TaskOutcome::Cancelled,
        AgentStopReason::Failed(_)
        | AgentStopReason::BudgetExhausted(_)
        | AgentStopReason::NoProgress(_) => {
            // An explicit owner rejection is not erased by a later timeout:
            // the task was declined, not failed by the model.
            if observations
                .iter()
                .rev()
                .find(|observation| observation.outcome.edit.is_some())
                .and_then(|observation| observation.outcome.edit.as_ref())
                .and_then(|edit| edit.apply.as_ref())
                .is_some_and(|apply| apply.applied.is_empty() && !apply.rejected.is_empty())
            {
                return TaskOutcome::Blocked;
            }
            // A budget stop that still produced an answer is an explicitly
            // partial result, never a completed task. An applied change makes
            // it a partial completion rather than a plain exhaustion.
            if matches!(stop, AgentStopReason::BudgetExhausted(_))
                && answer.is_some_and(|answer| matches!(answer.kind, AnswerKind::Exhausted { .. }))
            {
                let applied = observations.iter().any(|observation| {
                    observation
                        .outcome
                        .edit
                        .as_ref()
                        .and_then(|edit| edit.apply.as_ref())
                        .is_some_and(|apply| !apply.applied.is_empty())
                });
                return if applied {
                    TaskOutcome::PartiallyCompleted
                } else {
                    TaskOutcome::Exhausted
                };
            }
            if last_verification.is_some_and(|outcome| {
                !outcome.is_verified() && outcome != VerificationOutcome::NotRequested
            }) {
                TaskOutcome::VerificationFailed
            } else if matches!(stop, AgentStopReason::NoProgress(_)) {
                TaskOutcome::Blocked
            } else {
                TaskOutcome::Failed
            }
        }
        AgentStopReason::ProviderAccessDenied | AgentStopReason::ProviderAccessRevoked => {
            TaskOutcome::Blocked
        }
        AgentStopReason::Completed => {
            if answer.is_some_and(|answer| matches!(answer.kind, AnswerKind::Clarification { .. }))
            {
                return TaskOutcome::AwaitingInput;
            }
            let edits: Vec<&Observation> = observations
                .iter()
                .filter(|observation| observation.outcome.edit.is_some())
                .collect();
            if edits.is_empty() {
                // A read-only answer or ordinary conversation: nothing was
                // promised to be written. But a request to change something
                // that produced only reads made no changes - never "completed".
                // An explicit no-write instruction is a valid task of its own,
                // so a diagnostic answer is not a failed edit.
                if edit_intent.verb.is_some() && !edit_intent.read_only {
                    return TaskOutcome::NoChanges;
                }
                return TaskOutcome::Completed;
            }
            // The latest candidate is authoritative: an earlier failed
            // proposal that was superseded by a repair revision says nothing
            // about the task's final state (the attempt history is shown
            // separately).
            let last = edits.last().copied().unwrap();
            let apply = last
                .outcome
                .edit
                .as_ref()
                .and_then(|edit| edit.apply.as_ref());
            match apply {
                Some(report) if !report.applied.is_empty() => {
                    if report.is_success() && report.rejected.is_empty() {
                        TaskOutcome::Completed
                    } else {
                        TaskOutcome::PartiallyCompleted
                    }
                }
                _ => {
                    // A proposal that was only reviewed (or rejected) is never
                    // an applied implementation.
                    if last_verification.is_some_and(|outcome| {
                        !outcome.is_verified() && outcome != VerificationOutcome::NotRequested
                    }) {
                        TaskOutcome::VerificationFailed
                    } else {
                        TaskOutcome::Blocked
                    }
                }
            }
        }
    }
}

/// Continuations allowed for a truncated or empty closing turn.
const MAX_CONTINUATIONS: usize = 2;

/// Most evidence lines one deterministic budget summary lists.
const SUMMARY_EVIDENCE_LINES: usize = 12;

/// A host-built closing answer for a run stopped by a hard budget.
///
/// With model text it is clearly labelled as partial; without it the host
/// summarizes the collected evidence and the unresolved request so the run
/// never ends with nothing. It is never a claim that the task completed.
fn exhausted_answer(reason: &str, text: Option<&str>, observations: &[Observation]) -> AgentAnswer {
    let known: Vec<decision::KnownEvidence> = observations.iter().map(Observation::known).collect();
    match text.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => resolve_answer(
            AnswerKind::Exhausted {
                reason: reason.to_string(),
            },
            format!("Partial answer - {reason}; the task is not complete.\n\n{text}"),
            &known,
        ),
        None => {
            let mut body = format!("The run stopped before the task finished: {reason}.\n");
            if observations.is_empty() {
                body.push_str("\nNo project evidence was collected before the budget ended.\n");
            } else {
                body.push_str("\nEvidence collected (newest last):\n");
                let skipped = observations.len().saturating_sub(SUMMARY_EVIDENCE_LINES);
                if skipped > 0 {
                    body.push_str(&format!("- ... {skipped} earlier observation(s)\n"));
                }
                for observation in observations.iter().skip(skipped) {
                    let reference: String = observation.reference().chars().take(160).collect();
                    body.push_str(&format!(
                        "- {} = {} ({})\n",
                        observation.evidence_id,
                        reference,
                        observation.outcome.status.label()
                    ));
                }
                body.push_str(
                    "\nUnresolved: the original request was not completed. Ask a narrower \
                     question or continue from the cited evidence.\n",
                );
            }
            resolve_answer(
                AnswerKind::Exhausted {
                    reason: reason.to_string(),
                },
                body,
                &known,
            )
        }
    }
}

/// A previous execution of one canonical tool call, kept for safe reuse.
struct PriorCall {
    evidence_id: String,
    content: String,
    succeeded: bool,
    /// Workspace content generation when the call ran. Any approved write
    /// increments it, so nothing observed before the write is reused after.
    workspace_generation: u64,
    /// Observed file state for a read, compared before reusing it.
    file_revision: Option<crate::tools::SourceRevision>,
}

/// Whether a repeated call may reuse its earlier observation.
///
/// Reuse requires the same workspace content generation and, for a file read,
/// that the file's length and modification time are unchanged. Every other
/// case re-executes: a legitimate repeated read after a change is never
/// suppressed. Consent is checked by the caller before this point, so a
/// revoked permission can never reach a reuse.
fn may_reuse(
    call: &AgentToolCall,
    prior: &PriorCall,
    workspace_generation: u64,
    scope: &AuthorizedScope,
) -> bool {
    if prior.workspace_generation != workspace_generation {
        return false;
    }
    let AgentToolCall::Read(args) = call else {
        return true;
    };
    let Ok(path) = scope.resolve_existing(&args.path, crate::tools::scope::Expect::File) else {
        return false;
    };
    let Ok((_, metadata)) = scope.open_file(&path) else {
        return false;
    };
    let current = crate::tools::SourceRevision::new(
        metadata.len(),
        metadata.modified().ok().map(|time| time.into_std()),
    );
    prior
        .file_revision
        .is_some_and(|observed| !observed.may_have_changed(&current))
}

/// Imperative verbs that make a message a change request. The list is
/// deliberately conservative: a match is evidence of intent, not of scope.
const EDIT_VERBS: &[&str] = &[
    "fix",
    "change",
    "edit",
    "add",
    "remove",
    "delete",
    "refactor",
    "implement",
    "update",
    "rename",
    "write",
    "create",
    "replace",
    "modify",
    "correct",
    "move",
    "split",
    "extract",
    "rewrite",
    "patch",
    "repair",
    "clean up",
];

/// A contrast starts a new instruction: a negation before "but" does not
/// scope over the verb after it.
const CONTRAST_WORDS: &[&str] = &[
    "but", "however", "instead", "except", "rather", "though", "although", "yet", "whereas",
];

/// Objects of a negated change verb that make it a workspace-wide constraint.
/// A specific named target ("do not modify B", "do not touch tests/") is a
/// scoped prohibition, not a global one.
const GLOBAL_OBJECTS: &[&str] = &[
    "any file",
    "any files",
    "anything",
    "everything",
    "all files",
    "the files",
    "the file",
    "files",
    "file",
    "the code",
    "code",
    "the source",
    "the project",
    "the repository",
    "the workspace",
    "the tree",
    "changes",
    "the filesystem",
    "filesystem",
    "disk",
];

/// Explicit no-write instructions that are unambiguous on their own.
const READ_ONLY_PHRASES: &[&str] = &[
    "make no changes",
    "make no edits",
    "no file changes",
    "no writes",
    "without modification",
    "without modifying",
    "without changing",
    "without editing",
    "without writing",
    "leave it unchanged",
    "leave them unchanged",
    "leave the files unchanged",
];

fn contains_word(haystack: &str, needle: &str) -> bool {
    let boundary = |character: Option<char>| {
        character.is_none_or(|character| !character.is_alphanumeric() && character != '_')
    };
    let mut start = 0;
    while let Some(index) = haystack[start..].find(needle) {
        let begin = start + index;
        let end = begin + needle.len();
        if boundary(haystack[..begin].chars().next_back())
            && boundary(haystack[end..].chars().next())
        {
            return true;
        }
        start = begin + 1;
    }
    false
}

/// What the owner's message asks the run to do about writing, as far as the
/// host can tell without a model call. Intent metadata only: authorization
/// stays with the separate approval boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditIntent {
    /// The change-request verb of an imperative request, if any.
    pub verb: Option<&'static str>,
    /// The owner explicitly asked that nothing be written (including a
    /// negated request). This is a host constraint, not a hint: a proposed
    /// mutation is refused before anything is staged.
    pub read_only: bool,
}

impl EditIntent {
    /// A change request and a global no-write constraint at once: the
    /// instruction is contradictory, so the terminal asks before any
    /// mutation instead of guessing.
    pub fn is_conflict(self) -> bool {
        self.verb.is_some() && self.read_only
    }
}

/// Remove quoted code (fenced blocks and inline spans) so a verb inside an
/// example is never read as an instruction. Replaced by spaces so offsets and
/// word boundaries stay intact.
fn mask_quoted_code(text: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut fenced = false;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let _ = index;
        let marker = line.trim_start().starts_with("```");
        if marker {
            fenced = !fenced;
            masked.extend(line.chars().map(|_| ' '));
            continue;
        }
        if fenced {
            masked.extend(line.chars().map(|_| ' '));
        } else {
            masked.push_str(line);
        }
    }
    // Inline code spans: everything between paired backticks.
    let mut result = String::with_capacity(masked.len());
    let mut inside = false;
    for character in masked.chars() {
        if character == '`' {
            inside = !inside;
            result.push(' ');
            continue;
        }
        if inside && character != '\n' {
            result.push(' ');
        } else {
            result.push(character);
        }
    }
    result
}

/// The sentence-bounded text before `start`, after the last contrast word.
fn instruction_window(lower: &str, start: usize) -> &str {
    let before = &lower[..start];
    let mut begin = 0;
    for (index, character) in before.char_indices().rev() {
        if matches!(character, '.' | '!' | '?' | ';' | '\n') {
            begin = index + character.len_utf8();
            break;
        }
    }
    let window = &before[begin..];
    let words: Vec<&str> = window.split_whitespace().collect();
    if let Some(position) = words.iter().rposition(|word| {
        CONTRAST_WORDS
            .iter()
            .any(|contrast| word.trim_matches(|c: char| !c.is_alphanumeric()) == *contrast)
    }) {
        let contrast = words[position];
        if let Some(index) = window.rfind(contrast) {
            return &window[index + contrast.len()..];
        }
    }
    window
}

/// Whether an edit verb at this position is negated in its instruction.
fn negated_before(lower: &str, start: usize) -> bool {
    let window = instruction_window(lower, start);
    let negated = ["not", "never", "without", "avoid", "cannot", "no"]
        .iter()
        .any(|marker| contains_word(window, marker))
        || window.contains("n't");
    negated
}

/// Whether an informational phrase ("how to", "explain", ...) directly
/// governs the verb, so it describes rather than requests.
fn informational_before(lower: &str, start: usize) -> bool {
    let window = instruction_window(lower, start);
    [
        "how to",
        "how do i",
        "how can i",
        "how should i",
        "how would i",
        "ways to",
        "explain",
        "describe",
        "what happens if i",
    ]
    .iter()
    .any(|phrase| contains_word(window, phrase))
}

/// Whether the verb sits in a question sentence ("what files would you
/// change?"), which asks for information rather than an edit.
fn in_question(lower: &str, start: usize) -> bool {
    let before = &lower[..start];
    let begin = before
        .char_indices()
        .rev()
        .find(|(_, character)| matches!(character, '.' | '!' | '?' | ';' | '\n'))
        .map(|(index, character)| index + character.len_utf8())
        .unwrap_or(0);
    let rest = &lower[start..];
    let end = rest
        .char_indices()
        .find(|(_, character)| matches!(character, '.' | '!' | '?' | ';' | '\n'))
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    let sentence = &lower[begin..start + end];
    if !sentence.contains('?') && !lower[start + end..].starts_with('?') {
        return false;
    }
    sentence.split_whitespace().next().is_some_and(|first| {
        [
            "how", "what", "where", "why", "which", "who", "when", "does", "do", "is", "are",
            "should", "can", "could", "would", "explain", "describe",
        ]
        .iter()
        .any(|prefix| first.trim_matches(|c: char| !c.is_alphanumeric()) == *prefix)
    })
}

/// The object of a negated change verb, as a workspace-wide constraint?
fn object_is_global(lower: &str, after: usize) -> bool {
    let rest = &lower[after..];
    let end = rest
        .char_indices()
        .find(|(_, character)| matches!(character, '.' | '!' | '?' | ';' | '\n'))
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    let mut window = &rest[..end];
    if let Some((index, _)) = window
        .match_indices(char::is_whitespace)
        .find(|(index, _)| {
            CONTRAST_WORDS
                .iter()
                .any(|c| window[*index..].trim_start().starts_with(c))
        })
    {
        window = &window[..index];
    }
    let window = window.trim();
    if window.is_empty() {
        return true;
    }
    if window.starts_with("any ") || window.contains(" at all") {
        return true;
    }
    GLOBAL_OBJECTS
        .iter()
        .any(|object| contains_word(window, object))
}

/// What the message asks for: a change-request verb and/or an explicit
/// workspace-wide no-write constraint.
///
/// A genuine question ("how do I fix X?", "where is the parser?") stays a
/// question: only imperative requests count as edit intent. A negated request
/// ("do not modify any files") is a read-only instruction, while a scoped
/// prohibition ("fix A but do not modify B") keeps the positive request.
pub fn edit_intent(question: &str) -> EditIntent {
    let masked = mask_quoted_code(question);
    let lower = masked.to_lowercase();
    let mut intent = EditIntent::default();
    if READ_ONLY_PHRASES
        .iter()
        .any(|phrase| contains_word(&lower, phrase))
    {
        intent.read_only = true;
    }
    let mut cursor = 0;
    while let Some(index) = lower[cursor..].find(char::is_alphabetic) {
        let start = cursor + index;
        // Longest verb first so "clean up" wins over "clean".
        let found = EDIT_VERBS
            .iter()
            .filter(|verb| lower[start..].starts_with(**verb))
            .filter(|verb| {
                let end = start + verb.len();
                let boundary = |character: Option<char>| {
                    character.is_none_or(|c| !c.is_alphanumeric() && c != '_')
                };
                boundary(lower[..start].chars().next_back())
                    && boundary(lower[end..].chars().next())
            })
            .max_by_key(|verb| verb.len());
        let Some(verb) = found else {
            cursor = start + 1;
            continue;
        };
        let end = start + verb.len();
        if negated_before(&lower, start) {
            if object_is_global(&lower, end) {
                intent.read_only = true;
            }
        } else if !informational_before(&lower, start)
            && !in_question(&lower, start)
            && intent.verb.is_none()
        {
            intent.verb = Some(*verb);
        }
        cursor = end;
    }
    intent
}

/// What a run learned about the credential, from real provider responses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CredentialOutcome {
    #[default]
    Unknown,
    /// At least one provider response succeeded.
    Accepted,
    /// The provider rejected the credentials (401/403).
    Rejected,
    /// Throttled, timed out or unreachable: the credential is not invalidated.
    Temporary,
}

/// Final state of a run. Kept even when a budget stops the work, so observed
/// evidence is never discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOutcome {
    pub run_id: String,
    pub state: AgentState,
    pub stop: AgentStopReason,
    /// What the task achieved, distinct from `state`.
    pub task: TaskOutcome,
    /// What the provider responses said about the credential.
    pub credential: CredentialOutcome,
    pub answer: Option<AgentAnswer>,
    pub observations: Vec<Observation>,
    pub stats: AgentStats,
    /// Last streamed assistant text when the run did not close with an answer.
    pub partial_text: String,
}

impl AgentOutcome {
    /// A run that never started (authorization or scope failure).
    pub fn failed(run_id: impl Into<String>, stop: AgentStopReason) -> Self {
        let state = match &stop {
            AgentStopReason::Cancelled => AgentState::Cancelled,
            AgentStopReason::BudgetExhausted(_) => AgentState::BudgetExhausted,
            _ => AgentState::Failed,
        };
        let task = derive_task_outcome(&stop, None, &[], None, EditIntent::default());
        Self {
            run_id: run_id.into(),
            state,
            stop,
            task,
            credential: CredentialOutcome::Unknown,
            answer: None,
            observations: Vec::new(),
            stats: AgentStats::default(),
            partial_text: String::new(),
        }
    }

    pub fn summary(&self) -> String {
        let mut text = self.stop.label().to_string();
        if let Some(detail) = self.stop.detail() {
            text.push_str(": ");
            text.push_str(detail);
        }
        if let Some(answer) = &self.answer {
            text.push_str(" · ");
            text.push_str(&answer.summary());
        }
        text
    }

    /// Every observed evidence reference, newest last - the auditable trail.
    pub fn evidence(&self) -> Vec<String> {
        self.observations
            .iter()
            .map(|observation| format!("{} = {}", observation.evidence_id, observation.reference()))
            .collect()
    }
}

/// Events the terminal (or any client) renders. Only real execution is
/// reported; nothing is invented for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    State(AgentState),
    /// A validated tool call is about to execute.
    ToolStarted {
        call_id: String,
        label: String,
    },
    /// A tool finished; `activity` is a compact human line.
    ToolFinished {
        call_id: String,
        activity: String,
        evidence_id: String,
    },
    /// Streamed assistant text for the current turn.
    AnswerDelta(String),
    /// A nonempty streamed tool-call fragment arrived. Content-free by
    /// construction: it carries the call's index, the tool name once it is
    /// known and the accumulated argument byte count - never the arguments,
    /// partial code or any other payload text.
    ToolDelta {
        index: usize,
        name: Option<String>,
        argument_bytes: usize,
    },
    /// The run needs the user's consent before sending project content.
    ApprovalNeeded {
        request: Box<ApprovalRequest>,
    },
    /// A prepared edit proposal needs the user's per-patch decision. Nothing
    /// has been written at this point.
    PatchReviewNeeded {
        request: Box<PatchReviewRequest>,
    },
    /// Verification finished; the final write approval is bound to the exact
    /// reviewed bytes and the actual evidence. Nothing is written yet.
    FinalReviewNeeded {
        request: Box<FinalReviewRequest>,
    },
    /// Verification progress: approval prompt, stage results, final report.
    Verification(Box<VerificationUpdate>),
    /// Progress reported mid-run: request number, remaining deadline and the
    /// last actual step. Purely informational; it never changes a decision.
    Progress(Box<ProgressUpdate>),
    Usage(Usage),
    /// Terminal event. Always last.
    Finished(Box<AgentOutcome>),
}

/// What a client renders while verification runs. Every variant is a measured
/// fact from the verification engine, never an optimistic placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationUpdate {
    Preparing,
    /// The owner is asked to approve one exact program.
    ApprovalNeeded(Box<VerificationApproval>),
    /// Confinement is unavailable; the owner must separately decide whether
    /// unconfined execution is acceptable. Never implied by another approval.
    UnconfinedOptInNeeded(Box<UnconfinedOptIn>),
    StageStarted(VerificationCapability),
    StageFinished(Box<StageResult>),
    CleaningUp,
    /// A failed candidate is being sent back for a bounded revision.
    Repairing {
        revision: usize,
        max_revisions: usize,
    },
    /// The repair cycle ended without a revision.
    RepairStopped {
        reason: String,
    },
    /// Terminal for the verification: outcome, diagnostics and evidence.
    Finished(Box<VerificationReport>),
}

/// Verification configuration and approval channel for one agent run.
pub struct VerificationRun {
    pub session: VerificationSession,
    pub gate: VerificationGate,
    /// The separate informed opt-in for unconfined execution.
    pub isolation: crate::verification::IsolationGate,
    /// The final write approval, after verification.
    pub finals: FinalGate,
}

impl VerificationRun {
    /// No verification (the behavior before PR #31).
    pub fn disabled() -> Self {
        Self {
            session: VerificationSession::disabled(),
            gate: VerificationGate::Scripted(std::collections::VecDeque::new()),
            isolation: crate::verification::IsolationGate::Denied,
            finals: FinalGate::Scripted(std::collections::VecDeque::new()),
        }
    }
}

impl std::fmt::Debug for VerificationRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerificationRun")
            .field("session", &self.session)
            .field("gate", &self.gate)
            .finish()
    }
}

/// One request to a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelRequest {
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<decision::ToolSpec>,
    /// Stable prefix key for providers that cache prompts; `None` disables it.
    pub cache_key: Option<String>,
}

/// One normalized provider reply: text plus any tool proposals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelReply {
    pub content: String,
    pub tool_calls: Vec<RawToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Usage,
}

/// The adapter boundary. Implementations translate [`AgentModelRequest`] to a
/// provider wire format and normalize the reply; the engine never sees
/// provider JSON.
#[allow(async_fn_in_trait)]
pub trait AgentTransport {
    fn profile(&self) -> &ProviderProfile;

    async fn complete(
        &self,
        request: &AgentModelRequest,
        cancel: watch::Receiver<bool>,
        events: &mut Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError>;
}

/// Public facts about the workspace, without its absolute path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRole {
    User,
    Assistant,
}

/// Prior conversation turn supplied to the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMessage {
    pub role: HistoryRole,
    pub content: String,
}

/// Everything a run needs that is not a capability.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub run_id: String,
    pub question: String,
    pub workspace: WorkspaceSummary,
    pub history: Vec<HistoryMessage>,
    pub limits: AgentLimits,
    /// Where versioned recovery checkpoints may be persisted. `None` disables
    /// them; history-off sessions pass `None`.
    pub checkpoint_dir: Option<std::path::PathBuf>,
    /// A shared Atlas graph session for this workspace, if the client keeps
    /// one. Without it the run indexes privately and forgets the index.
    pub atlas: Option<atlas::AtlasHandle>,
}

/// Internal progress accumulator.
struct Progress {
    run_id: String,
    stats: AgentStats,
    observations: Vec<Observation>,
    partial_text: String,
    deadline: Option<tokio::time::Instant>,
    started: std::time::Instant,
    /// The most recent verification outcome, for the task-outcome derivation.
    last_verification: Option<VerificationOutcome>,
    /// What the provider responses have said about the credential.
    credential: CredentialOutcome,
    /// What the question asked for: a change-request verb and/or an explicit
    /// no-write constraint. A run that only read files after a change request
    /// made no changes - it did not complete it - while a read-only request
    /// answered by reads is complete.
    edit_intent: EditIntent,
}

impl Progress {
    fn known(&self) -> Vec<decision::KnownEvidence> {
        self.observations.iter().map(Observation::known).collect()
    }

    fn deadline_exceeded(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
    }

    /// A snapshot for the client's activity line, measured at this instant.
    fn progress_update(&self, detail: impl Into<String>) -> ProgressUpdate {
        ProgressUpdate {
            request: self.stats.requests,
            remaining_ms: self.deadline.map(|deadline| {
                deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .as_millis() as u64
            }),
            detail: detail.into(),
        }
    }

    /// Human review time is not active work: the run deadline is extended by
    /// exactly the time the owner spent deciding.
    fn extend_deadline(&mut self, waited: std::time::Duration) {
        self.deadline = self.deadline.map(|deadline| deadline + waited);
    }

    fn merge_usage(&mut self, usage: &Usage) {
        let merge = |slot: &mut Option<u64>, value: Option<u64>| {
            if let Some(value) = value {
                *slot = Some(slot.unwrap_or(0) + value);
            }
        };
        merge(&mut self.stats.usage.prompt_tokens, usage.prompt_tokens);
        merge(&mut self.stats.usage.cached_tokens, usage.cached_tokens);
        merge(
            &mut self.stats.usage.completion_tokens,
            usage.completion_tokens,
        );
        merge(&mut self.stats.usage.total_tokens, usage.total_tokens);
    }

    async fn finish(
        mut self,
        events: &mut Sender<AgentEvent>,
        stop: AgentStopReason,
        answer: Option<AgentAnswer>,
    ) -> AgentOutcome {
        let state = match &stop {
            AgentStopReason::Completed => AgentState::Completed,
            AgentStopReason::Cancelled => AgentState::Cancelled,
            AgentStopReason::BudgetExhausted(_) => AgentState::BudgetExhausted,
            _ => AgentState::Failed,
        };
        self.stats.total_ms = self.started.elapsed().as_millis() as u64;
        let task = derive_task_outcome(
            &stop,
            answer.as_ref(),
            &self.observations,
            self.last_verification,
            self.edit_intent,
        );
        let outcome = AgentOutcome {
            run_id: std::mem::take(&mut self.run_id),
            state,
            stop,
            task,
            credential: self.credential,
            answer,
            observations: std::mem::take(&mut self.observations),
            stats: std::mem::take(&mut self.stats),
            partial_text: std::mem::take(&mut self.partial_text),
        };
        let _ = events.send(AgentEvent::State(state)).await;
        let _ = events
            .send(AgentEvent::Finished(Box::new(outcome.clone())))
            .await;
        outcome
    }
}

async fn emit(events: &mut Sender<AgentEvent>, event: AgentEvent) {
    let _ = events.send(event).await;
}

async fn until_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending::<()>().await,
    }
}

/// Execute one agent run.
///
/// The caller has already authorized filesystem access ([`AuthorizedScope`]).
/// Provider-bound content additionally requires [`ProviderConsent`], checked
/// before every tool execution and every request that carries observations.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent<T: AgentTransport>(
    config: AgentConfig,
    transport: &T,
    scope: Arc<AuthorizedScope>,
    consent: ProviderConsent,
    mut approvals: ApprovalGate,
    mut patches: PatchGate,
    verification: VerificationRun,
    cancel: watch::Receiver<bool>,
    events: &mut Sender<AgentEvent>,
) -> AgentOutcome {
    let profile = transport.profile().clone();
    // The client's graph session, or a private one for this run.
    let atlas_handle = config.atlas.clone().unwrap_or_else(atlas::new_handle);
    let mut progress = Progress {
        run_id: config.run_id.clone(),
        stats: AgentStats::default(),
        observations: Vec::new(),
        partial_text: String::new(),
        deadline: config
            .limits
            .deadline
            .map(|duration| tokio::time::Instant::now() + duration),
        started: std::time::Instant::now(),
        last_verification: None,
        credential: CredentialOutcome::Unknown,
        edit_intent: edit_intent(&config.question),
    };
    // Bounded continuations of a truncated or empty closing turn.
    let mut continuations = 0usize;
    // Text received before a continuation, joined with the final part.
    let mut continued_text = String::new();
    let mut run_consent = RunConsent::new(&consent);
    let mut conversation = Conversation::new(
        &config.workspace,
        &config.history,
        &config.question,
        run_consent.is_authorized(),
    );
    let mut tools_enabled = true;
    // Set when a budget stopped tool use but one request remains: the next
    // reply is the bounded final synthesis and is always terminal.
    let mut synthesis: Option<String> = None;
    // Turns in a row where the model requested tools it no longer has
    // (after a denial, or while synthesizing).
    let mut unavailable_tool_streak = 0usize;
    let mut call_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut last_observation: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    // Executed calls by canonical identity, for safe evidence reuse.
    let mut prior_calls: std::collections::HashMap<String, PriorCall> =
        std::collections::HashMap::new();
    // Incremented after every approved write: nothing observed before it is
    // reused afterwards.
    let mut workspace_generation = 0u64;
    let mut authorization_streak = 0usize;
    // Bounded repair state is separate from the protocol-repair counter above.
    let mut repair = RepairCoordinator::new(config.limits.repair.clone());
    let mut repair_baseline: Option<edit::EditProposal> = None;
    // One informed opt-in covers this run; each stage still has its own approval.
    let mut unconfined_opt_in = false;
    let VerificationRun {
        session: verification_session,
        gate: mut verification_gate,
        isolation: mut isolation_gate,
        finals: mut final_gate,
    } = verification;

    emit(events, AgentEvent::State(AgentState::Preparing)).await;

    'run: loop {
        if *cancel.borrow() {
            return progress
                .finish(events, AgentStopReason::Cancelled, None)
                .await;
        }
        if progress.deadline_exceeded() {
            return progress
                .finish(
                    events,
                    AgentStopReason::BudgetExhausted(String::from("run deadline reached")),
                    None,
                )
                .await;
        }
        if progress.stats.requests >= config.limits.max_requests {
            let reason = format!(
                "provider request budget ({} requests) reached",
                config.limits.max_requests
            );
            // A pending synthesis can no longer be requested: the host
            // summarizes what it has instead of ending with nothing.
            let answer = synthesis.take().map(|synthesis_reason| {
                exhausted_answer(&synthesis_reason, None, &progress.observations)
            });
            return progress
                .finish(events, AgentStopReason::BudgetExhausted(reason), answer)
                .await;
        }
        if !progress.observations.is_empty() && !run_consent.is_authorized() {
            let stop = if run_consent.was_revoked() {
                AgentStopReason::ProviderAccessRevoked
            } else {
                AgentStopReason::ProviderAccessDenied
            };
            return progress.finish(events, stop, None).await;
        }

        let budget = context::request_budget(&profile, &config.limits);
        let (messages, _context_stats) = conversation.assemble(budget);
        let request = AgentModelRequest {
            messages,
            tools: if tools_enabled {
                decision::tool_catalog()
            } else {
                Vec::new()
            },
            cache_key: Some(format!("recall-{}", config.run_id)),
        };

        emit(events, AgentEvent::State(AgentState::WaitingForProvider)).await;
        // Every provider request made inside a repair cycle counts against the
        // repair budget, including retries.
        if repair.is_active() {
            if let Err(stop) = repair.charge(RepairCost {
                model_requests: 1,
                ..RepairCost::default()
            }) {
                return progress
                    .finish(events, repair_stop_reason(stop), None)
                    .await;
            }
        }
        progress.stats.requests += 1;
        emit(
            events,
            AgentEvent::Progress(Box::new(progress.progress_update(format!(
                "request {} sent · awaiting the response",
                progress.stats.requests
            )))),
        )
        .await;
        let mut cancel_select = cancel.clone();
        // A cloned sender keeps the call future from borrowing `events`, so
        // the ending branches can still emit.
        let mut call_events = events.clone();
        let call_started = std::time::Instant::now();
        let call = transport.complete(&request, cancel.clone(), &mut call_events);
        tokio::pin!(call);
        let reply = tokio::select! {
            biased;
            _ = cancel_select.changed() => {
                return progress.finish(events, AgentStopReason::Cancelled, None).await;
            }
            _ = until_deadline(progress.deadline) => {
                return progress.finish(events, AgentStopReason::BudgetExhausted(String::from("run deadline reached")), None).await;
            }
            result = &mut call => result,
        };
        let reply = match reply {
            Ok(reply) => reply,
            // The one synthesis request is terminal whatever happens: a
            // provider failure still ends with the host's partial summary.
            Err(error) if synthesis.is_some() => {
                let reason = synthesis.take().expect("checked");
                if error == ProviderError::Cancelled {
                    return progress
                        .finish(events, AgentStopReason::Cancelled, None)
                        .await;
                }
                let detail = match &error {
                    ProviderError::Timeout => String::from("the provider timed out"),
                    other => other.to_string(),
                };
                let answer = exhausted_answer(&reason, None, &progress.observations);
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(format!(
                            "{reason}; the final request failed ({detail})"
                        )),
                        Some(answer),
                    )
                    .await;
            }
            Err(ProviderError::Cancelled) => {
                return progress
                    .finish(events, AgentStopReason::Cancelled, None)
                    .await;
            }
            Err(ProviderError::Timeout) => {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(String::from("provider timeout")),
                        None,
                    )
                    .await;
            }
            Err(ProviderError::InvalidDecision(message)) => {
                // A malformed decision is repairable within the run's budget.
                if progress.stats.repairs >= config.limits.max_repairs {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the model kept returning malformed decisions ({message})"
                            )),
                            None,
                        )
                        .await;
                }
                progress.stats.repairs += 1;
                conversation.push_group(vec![AgentMessage::User(format!(
                    "[protocol] Your previous reply was rejected: {message}. \
                     Reply with one decision in the agreed format, using only the provided tools."
                ))]);
                continue;
            }
            Err(error) => {
                progress.credential = match &error {
                    ProviderError::Unauthorized => CredentialOutcome::Rejected,
                    ProviderError::Throttled
                    | ProviderError::Timeout
                    | ProviderError::Network(_)
                    | ProviderError::ServerError(_) => CredentialOutcome::Temporary,
                    _ => progress.credential,
                };
                return progress
                    .finish(events, AgentStopReason::Failed(error.to_string()), None)
                    .await;
            }
        };
        progress.credential = CredentialOutcome::Accepted;
        let call_ms = call_started.elapsed().as_millis() as u64;
        progress.stats.provider_ms += call_ms;
        progress.stats.per_request.push(RequestStat {
            elapsed_ms: call_ms,
            usage: reply.usage.clone(),
        });
        progress.merge_usage(&reply.usage);
        if repair.is_active() {
            let tokens = reply.usage.total_tokens.or_else(|| {
                match (reply.usage.prompt_tokens, reply.usage.completion_tokens) {
                    (Some(prompt), Some(completion)) => Some(prompt + completion),
                    (Some(prompt), None) => Some(prompt),
                    (None, Some(completion)) => Some(completion),
                    (None, None) => None,
                }
            });
            if let Err(stop) = repair.charge(RepairCost {
                tokens,
                ..RepairCost::default()
            }) {
                return progress
                    .finish(events, repair_stop_reason(stop), None)
                    .await;
            }
        }
        if reply.usage.prompt_tokens.is_some()
            || reply.usage.completion_tokens.is_some()
            || reply.usage.total_tokens.is_some()
            || reply.usage.cached_tokens.is_some()
        {
            emit(events, AgentEvent::Usage(reply.usage.clone())).await;
        }
        emit(events, AgentEvent::State(AgentState::ReceivingDecision)).await;
        progress.partial_text = reply.content.clone();

        if let Some(reason) = synthesis.take() {
            // Exactly one bounded closing request after a budget stopped tool
            // use. Whatever this reply contains, it is terminal: any tool call
            // in it is never validated or executed.
            emit(events, AgentEvent::State(AgentState::GeneratingAnswer)).await;
            let answer = exhausted_answer(&reason, Some(&reply.content), &progress.observations);
            return progress
                .finish(
                    events,
                    AgentStopReason::BudgetExhausted(reason),
                    Some(answer),
                )
                .await;
        }

        if reply.tool_calls.is_empty() {
            // Closing turn: a final answer (or a question, or a refusal).
            let finish = reply.finish_reason.as_deref();
            let empty = reply.content.trim().is_empty();
            if finish == Some("content_filter") {
                return progress
                    .finish(
                        events,
                        AgentStopReason::Failed(String::from(
                            "the provider filtered the reply (content_filter); nothing is shown as an answer",
                        )),
                        None,
                    )
                    .await;
            }
            // A truncated or empty turn is not a final answer. Nothing is
            // claimed as completed; the draft stays in the conversation and a
            // bounded continuation is attempted only within the run's budget.
            if finish == Some("length") || empty {
                let continuable = continuations < MAX_CONTINUATIONS;
                if continuable
                    && !*cancel.borrow()
                    && !progress.deadline_exceeded()
                    && progress.stats.requests < config.limits.max_requests
                {
                    continuations += 1;
                    continued_text.push_str(&reply.content);
                    let mut group = Vec::new();
                    if !reply.content.is_empty() {
                        group.push(AgentMessage::Assistant(reply.content.clone()));
                    }
                    group.push(AgentMessage::User(if finish == Some("length") {
                        String::from(
                            "[protocol] Your previous reply was cut off by the output limit. \
                             Continue exactly where it stopped; do not repeat text already written.",
                        )
                    } else {
                        String::from(
                            "[protocol] Your previous reply was empty. Answer the user's request \
                             or call a tool; do not return an empty reply.",
                        )
                    }));
                    conversation.push_group(group);
                    continue 'run;
                }
                let why = if finish == Some("length") {
                    "the model's reply hit the output limit and could not be completed"
                } else {
                    "the model returned an empty reply"
                };
                progress.partial_text = format!("{continued_text}{}", reply.content);
                return progress
                    .finish(events, AgentStopReason::NoProgress(String::from(why)), None)
                    .await;
            }
            let answer = resolve_answer(
                AnswerKind::Answer,
                format!("{continued_text}{}", reply.content),
                &progress.known(),
            );
            emit(events, AgentEvent::State(AgentState::GeneratingAnswer)).await;
            return progress
                .finish(events, AgentStopReason::Completed, Some(answer))
                .await;
        }

        let calls = match validate_calls(&reply.tool_calls) {
            Ok(calls) => calls,
            Err(error) => {
                if progress.stats.repairs >= config.limits.max_repairs {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the model kept proposing invalid tool calls ({error})"
                            )),
                            None,
                        )
                        .await;
                }
                progress.stats.repairs += 1;
                let mut group = vec![AgentMessage::AssistantToolCalls {
                    content: (!reply.content.is_empty()).then(|| reply.content.clone()),
                    calls: reply.tool_calls.clone(),
                }];
                for call in &reply.tool_calls {
                    group.push(AgentMessage::ToolResult {
                        call_id: call.id.clone(),
                        content: format!(
                            "The host rejected this proposal: {error}. Nothing was executed. \
                             Use only the provided tools with valid JSON arguments."
                        ),
                    });
                }
                conversation.push_group(group);
                continue;
            }
        };

        if !tools_enabled && !calls.is_empty() {
            unavailable_tool_streak += 1;
            if unavailable_tool_streak >= 3 {
                // The model keeps asking for tools it cannot have; another
                // identical round cannot make progress.
                return progress
                    .finish(
                        events,
                        AgentStopReason::NoProgress(String::from(
                            "the model kept requesting tools that are unavailable in this run",
                        )),
                        None,
                    )
                    .await;
            }
            let mut group = vec![AgentMessage::AssistantToolCalls {
                content: (!reply.content.is_empty()).then(|| reply.content.clone()),
                calls: reply.tool_calls.clone(),
            }];
            for call in &reply.tool_calls {
                group.push(AgentMessage::ToolResult {
                    call_id: call.id.clone(),
                    content: String::from(
                        "Tools are disabled for this run after the user denied project access. \
                         Answer from the conversation only; no tool call will execute.",
                    ),
                });
            }
            conversation.push_group(group);
            continue;
        }
        unavailable_tool_streak = 0;

        // Resolve observation references inside the engine: the model never
        // supplies integrity information it cannot verify, and a stale,
        // partial, fabricated or cross-workspace reference is refused before
        // anything is staged.
        let mut calls = calls;
        let mut reference_error = None;
        for call in &mut calls {
            if let Err(error) = resolve_edit_references(call, &progress.observations, &scope) {
                reference_error = Some(error);
                break;
            }
        }
        if let Some(error) = reference_error {
            let mut group = vec![AgentMessage::AssistantToolCalls {
                content: (!reply.content.is_empty()).then(|| reply.content.clone()),
                calls: reply.tool_calls.clone(),
            }];
            for pending in &reply.tool_calls {
                group.push(AgentMessage::ToolResult {
                    call_id: pending.id.clone(),
                    content: format!(
                        "The host refused this proposal: {error}. Nothing was written or executed. \
                         Read the file again and reference the new observation, or use the complete \
                         digest that read observation prints."
                    ),
                });
            }
            conversation.push_group(group);
            continue 'run;
        }

        if let Some(control) = calls.iter().find(|call| call.is_control()) {
            let (kind, text) = match control {
                AgentToolCall::Clarify { question } => (
                    AnswerKind::Clarification {
                        question: question.clone(),
                    },
                    question.clone(),
                ),
                AgentToolCall::Insufficient { summary } => (
                    AnswerKind::InsufficientEvidence {
                        summary: summary.clone(),
                    },
                    summary.clone(),
                ),
                _ => unreachable!("is_control"),
            };
            let answer = resolve_answer(kind, text, &progress.known());
            return progress
                .finish(events, AgentStopReason::Completed, Some(answer))
                .await;
        }

        // Execute the turn's calls in order, all or nothing after validation.
        let mut group = vec![AgentMessage::AssistantToolCalls {
            content: (!reply.content.is_empty()).then(|| reply.content.clone()),
            calls: reply.tool_calls.clone(),
        }];
        for (call, raw) in calls.iter().zip(reply.tool_calls.iter()) {
            if *cancel.borrow() {
                return progress
                    .finish(events, AgentStopReason::Cancelled, None)
                    .await;
            }
            if progress.deadline_exceeded() {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(String::from("run deadline reached")),
                        None,
                    )
                    .await;
            }
            // Hard budgets are checked before every execution. When one is
            // spent - or the remaining requests must be kept for a closing
            // answer - no further tool runs. One bounded synthesis request is
            // made when a request remains; otherwise the host summarizes the
            // collected evidence instead of ending with nothing.
            let tool_budget_spent = progress.stats.tool_calls >= config.limits.max_tool_calls;
            let observation_budget_spent =
                progress.stats.observation_bytes >= config.limits.max_observation_bytes;
            // Keep the last request for a closing answer, but only once there
            // is evidence worth closing over: a first turn with no
            // observations is better spent on the tool itself.
            let request_reserve = !progress.observations.is_empty()
                && progress.stats.requests + 1 >= config.limits.max_requests;
            if tool_budget_spent || observation_budget_spent || request_reserve {
                let reason = if tool_budget_spent {
                    format!(
                        "tool budget ({} calls) reached",
                        config.limits.max_tool_calls
                    )
                } else if observation_budget_spent {
                    String::from("observation byte budget reached")
                } else {
                    format!(
                        "provider request budget ({} requests) reached",
                        config.limits.max_requests
                    )
                };
                // Every proposed call still needs a result in the
                // conversation: the ones not executed are answered honestly.
                let answered = group.len().saturating_sub(1);
                for pending in reply.tool_calls.iter().skip(answered) {
                    group.push(AgentMessage::ToolResult {
                        call_id: pending.id.clone(),
                        content: format!(
                            "[budget] Not executed: {reason}. Do not request more tools; \
                             answer from the evidence already collected."
                        ),
                    });
                }
                conversation.push_group(group);
                if progress.stats.requests >= config.limits.max_requests {
                    // Nothing remains to ask: a deterministic summary only.
                    let answer = exhausted_answer(&reason, None, &progress.observations);
                    return progress
                        .finish(
                            events,
                            AgentStopReason::BudgetExhausted(reason),
                            Some(answer),
                        )
                        .await;
                }
                tools_enabled = false;
                synthesis = Some(reason.clone());
                conversation.push_group(vec![AgentMessage::User(format!(
                    "[budget] {reason}. No more tools can run in this run. Answer the \
                     user's request now from the evidence already collected, citing \
                     evidence ids. If the evidence is insufficient, say exactly what \
                     is missing."
                ))]);
                emit(
                    events,
                    AgentEvent::Progress(Box::new(
                        progress.progress_update("preparing an answer within budget"),
                    )),
                )
                .await;
                continue 'run;
            }

            // The owner may have asked for no writes at all. That is a host
            // constraint, not a suggestion: a proposed mutation is refused
            // before anything is staged, whatever the model intended.
            if progress.edit_intent.read_only
                && call.tool_kind() == Some(crate::tools::ToolKind::Edit)
            {
                group.push(AgentMessage::ToolResult {
                    call_id: raw.id.clone(),
                    content: String::from(
                        "[read-only] Not executed: the request explicitly asked for no file \
                         changes. Do not propose edits; answer the request from what you have \
                         already read.",
                    ),
                });
                continue;
            }

            // Provider-bound content needs consent; local trust is not enough.
            if !run_consent.is_authorized() {
                if run_consent.was_revoked() {
                    return progress
                        .finish(events, AgentStopReason::ProviderAccessRevoked, None)
                        .await;
                }
                let request = ApprovalRequest::new(
                    &config.workspace.name,
                    &profile.name,
                    &profile.host,
                    &call.label(),
                )
                .with_root(scope.root().display().to_string());
                emit(
                    events,
                    AgentEvent::ApprovalNeeded {
                        request: Box::new(request.clone()),
                    },
                )
                .await;
                emit(events, AgentEvent::State(AgentState::AwaitingAuthorization)).await;
                emit(
                    events,
                    AgentEvent::Progress(Box::new(
                        progress.progress_update("awaiting your sharing approval"),
                    )),
                )
                .await;
                let mut cancel_wait = cancel.clone();
                let approval_started = std::time::Instant::now();
                let consent_deadline = tokio::time::Instant::now() + REVIEW_ALLOWANCE;
                let decision = tokio::select! {
                    biased;
                    _ = cancel_wait.changed() => {
                        return progress.finish(events, AgentStopReason::Cancelled, None).await;
                    }
                    _ = tokio::time::sleep_until(consent_deadline) => {
                        return progress
                            .finish(
                                events,
                                AgentStopReason::BudgetExhausted(String::from(
                                    "the consent prompt waited too long",
                                )),
                                None,
                            )
                            .await;
                    }
                    decision = approvals.ask(&request) => decision,
                };
                let approval_waited = approval_started.elapsed();
                progress.stats.approval_ms += approval_waited.as_millis() as u64;
                progress.extend_deadline(approval_waited);
                match decision {
                    ApprovalDecision::AllowOnce => run_consent.grant_once(),
                    ApprovalDecision::AllowSession => run_consent.grant_session(),
                    ApprovalDecision::Deny => {
                        run_consent.deny();
                        tools_enabled = false;
                        for pending in &reply.tool_calls {
                            group.push(AgentMessage::ToolResult {
                                call_id: pending.id.clone(),
                                content: String::from(
                                    "The user denied project content transmission. \
                                     Answer without project access.",
                                ),
                            });
                        }
                        conversation.push_group(group);
                        continue 'run;
                    }
                }
                if !run_consent.is_authorized() {
                    return progress
                        .finish(events, AgentStopReason::ProviderAccessRevoked, None)
                        .await;
                }
            }

            let key = call.canonical_key();
            let count = {
                let count = call_counts.entry(key.clone()).or_insert(0);
                *count += 1;
                *count
            };
            // Safe reuse: an identical read-only call whose earlier result
            // still applies (no approved write since, file unchanged for
            // reads, consent still granted above) is answered from the
            // recorded evidence instead of executing again. A changed
            // workspace always re-executes.
            //
            // Edit proposals are excluded: repeating one is a repair concern,
            // handled by the repair coordinator's own precheck (an identical
            // revision stops before another review or verification).
            let reuse_eligible = !matches!(call, AgentToolCall::ProposeEdits { .. });
            if reuse_eligible && count >= 2 {
                if let Some(prior) = prior_calls.get(&key) {
                    if may_reuse(call, prior, workspace_generation, &scope) {
                        progress.stats.duplicate_calls += 1;
                        let note = if prior.succeeded {
                            format!(
                                "[duplicate] This exact call already ran as {}; nothing in the \
                                 project changed since, so its result still applies. Reuse that \
                                 evidence instead of repeating the call.\n{}",
                                prior.evidence_id, prior.content
                            )
                        } else {
                            format!(
                                "[duplicate] This exact call already failed as {} with the same \
                                 inputs; repeating it cannot make progress. Change the arguments \
                                 or report insufficient evidence.\n{}",
                                prior.evidence_id, prior.content
                            )
                        };
                        group.push(AgentMessage::ToolResult {
                            call_id: raw.id.clone(),
                            content: note,
                        });
                        if count >= 3 {
                            return progress
                                .finish(
                                    events,
                                    AgentStopReason::NoProgress(format!(
                                        "the model repeated the same tool call {count} times \
                                         without progress"
                                    )),
                                    None,
                                )
                                .await;
                        }
                        continue;
                    }
                }
            }
            if !reuse_eligible && count >= 3 {
                progress.stats.duplicate_calls += 1;
                return progress
                    .finish(
                        events,
                        AgentStopReason::NoProgress(format!(
                            "the model repeated the same tool call {count} times"
                        )),
                        None,
                    )
                    .await;
            }

            // Every tool execution inside a repair cycle is repair work,
            // charged before it runs.
            if let Err(stop) = repair.charge_tool_call() {
                return progress
                    .finish(events, repair_stop_reason(stop), None)
                    .await;
            }

            let operation_id =
                new_operation_id(call.tool_kind().expect("control calls were handled above"));
            let Some(tool_request) = call.to_request(operation_id) else {
                unreachable!("control calls were handled above");
            };
            emit(
                events,
                AgentEvent::ToolStarted {
                    call_id: raw.id.clone(),
                    label: call.label(),
                },
            )
            .await;
            emit(events, AgentEvent::State(AgentState::ExecutingTool)).await;
            let cancellation = Cancellation::new();
            let token = cancellation.clone();
            let scope_for_tool = Arc::clone(&scope);
            let request_for_tool = tool_request.clone();
            let atlas_for_tool = atlas_handle.clone();
            let mut handle = tokio::task::spawn_blocking(move || {
                if matches!(
                    request_for_tool.arguments(),
                    crate::tools::ToolArguments::Atlas(_)
                ) {
                    atlas::execute(&request_for_tool, &atlas_for_tool, &scope_for_tool, &token)
                } else {
                    request_for_tool.execute(&scope_for_tool, &token)
                }
            });
            let mut cancel_tool = cancel.clone();
            let tool_started = std::time::Instant::now();
            let outcome = tokio::select! {
                biased;
                _ = cancel_tool.changed() => {
                    cancellation.cancel();
                    return progress.finish(events, AgentStopReason::Cancelled, None).await;
                }
                _ = until_deadline(progress.deadline) => {
                    cancellation.cancel();
                    return progress.finish(events, AgentStopReason::BudgetExhausted(String::from("run deadline reached")), None).await;
                }
                result = &mut handle => match result {
                    Ok(outcome) => outcome,
                    Err(error) => ToolOutcome::failed(
                        tool_request.operation_id(),
                        scope.workspace_id(),
                        tool_request.kind(),
                        ToolFailure::Io { path: None, message: format!("tool task failed: {error}") },
                    ),
                },
            };
            let tool_elapsed_ms = tool_started.elapsed().as_millis() as u64;
            progress.stats.tool_ms += tool_elapsed_ms;
            if call.tool_kind() == Some(crate::tools::ToolKind::Read) {
                progress.stats.read_ms += tool_elapsed_ms;
            }
            progress.stats.tool_calls += 1;
            emit(events, AgentEvent::State(AgentState::ReceivingObservation)).await;

            // A prepared edit proposal is reviewed, verified and finally
            // re-approved by the owner before any write. Every intermediate
            // decision is bound to exact bytes and exact evidence.
            let edit_started = std::time::Instant::now();
            let step = handle_edit_candidate(
                call,
                outcome,
                &scope,
                &config.workspace.name,
                &verification_session,
                &mut verification_gate,
                &mut isolation_gate,
                &mut unconfined_opt_in,
                &mut final_gate,
                &mut patches,
                &mut repair,
                &mut repair_baseline,
                &mut progress.stats,
                &mut progress.last_verification,
                &cancel,
                &mut progress.deadline,
                &config.run_id,
                config.checkpoint_dir.as_deref(),
                events,
            )
            .await;
            progress.stats.edit_ms += edit_started.elapsed().as_millis() as u64;
            let (outcome, verification_note) = match step {
                EditStep::Continue { outcome, note } => (*outcome, note),
                EditStep::Stop(reason) => return progress.finish(events, reason, None).await,
            };
            // An approved write changed the workspace: refresh the graph session
            // for the next Atlas question in this run or session. Paths are
            // re-read exactly; the next query would also self-heal, so a
            // failed refresh is reported, never fatal.
            if let Some(apply) = outcome.edit.as_ref().and_then(|edit| edit.apply.as_ref()) {
                if apply.is_success() {
                    if !apply.applied.is_empty() {
                        // Earlier observations may be stale now: nothing is
                        // reused across an approved write.
                        workspace_generation += 1;
                    }
                    let paths = atlas::applied_paths(apply);
                    if !paths.is_empty() {
                        let atlas_for_refresh = atlas_handle.clone();
                        let scope_for_refresh = Arc::clone(&scope);
                        let refresh_note = tokio::task::spawn_blocking(move || {
                            atlas::refresh_after_apply(
                                &atlas_for_refresh,
                                &scope_for_refresh,
                                &paths,
                            )
                        })
                        .await
                        .unwrap_or_default();
                        if let Some(note) = refresh_note {
                            emit(
                                events,
                                AgentEvent::Progress(Box::new(progress.progress_update(format!(
                                    "graph refresh failed ({note}); the next Atlas query reindexes"
                                )))),
                            )
                            .await;
                        }
                    }
                }
            }
            if is_authorization_failure(&outcome) {
                authorization_streak += 1;
                if authorization_streak >= 3 {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(String::from(
                                "repeated authorization failures for the same kind of request",
                            )),
                            None,
                        )
                        .await;
                }
            } else {
                authorization_streak = 0;
            }

            let evidence_id = format!("E{}", progress.observations.len() + 1);
            let remaining = config
                .limits
                .max_observation_bytes
                .saturating_sub(progress.stats.observation_bytes);
            // The verification note is part of the same byte budget as the
            // observation: reserve its bytes first, then bound the whole
            // serialized message, never the pieces separately.
            let note_text = verification_note.map(|note| {
                format!(
                    "\n[verification: {}]",
                    crate::agent::evidence::truncate_bytes(&note, 4 * 1024)
                )
            });
            let note_bytes = note_text
                .as_ref()
                .map(|note| note.len() as u64)
                .unwrap_or(0);
            let observation_budget = remaining.saturating_sub(note_bytes);
            let observation =
                Observation::new(&evidence_id, Some(raw.id.clone()), tool_request, outcome);
            let mut content =
                context::observation_content(&observation, &config.limits, observation_budget);
            if let Some(note) = note_text {
                if content.len() as u64 + note.len() as u64 <= remaining {
                    content.push_str(&note);
                }
            }
            if content.len() as u64 > remaining {
                content = crate::agent::evidence::truncate_bytes(&content, remaining);
            }
            progress.stats.observation_bytes += content.len() as u64;
            let activity = observation.activity_label();
            let reference = observation.reference();
            if let Some(previous) = last_observation.get(&key) {
                if *previous == content {
                    progress.stats.duplicate_calls += 1;
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the same tool call returned unchanged output ({reference})"
                            )),
                            None,
                        )
                        .await;
                }
            }
            last_observation.insert(key.clone(), content.clone());
            // Recorded for reuse: identity, exact content, workspace state at
            // the time and (for reads) the observed file revision.
            prior_calls.insert(
                key,
                PriorCall {
                    evidence_id: evidence_id.clone(),
                    content: content.clone(),
                    succeeded: observation.is_success(),
                    workspace_generation,
                    file_revision: observation.outcome.read.as_ref().map(|read| read.revision),
                },
            );
            group.push(AgentMessage::ToolResult {
                call_id: raw.id.clone(),
                content,
            });
            progress.observations.push(observation);
            emit(
                events,
                AgentEvent::ToolFinished {
                    call_id: raw.id.clone(),
                    activity: activity.clone(),
                    evidence_id,
                },
            )
            .await;
            emit(
                events,
                AgentEvent::Progress(Box::new(progress.progress_update(format!(
                    "{activity} · tool {}/{}",
                    progress.stats.tool_calls, config.limits.max_tool_calls
                )))),
            )
            .await;
        }
        conversation.push_group(group);
        // Tell the decision process how much tool budget is left, so it can
        // plan a closing answer instead of discovering the limit by hitting it.
        let remaining = config
            .limits
            .max_tool_calls
            .saturating_sub(progress.stats.tool_calls);
        if remaining > 0 && remaining <= 3 {
            conversation.push_group(vec![AgentMessage::User(format!(
                "[budget] {remaining} of {} tool call(s) remain in this run. Prefer targeted \
                 calls and be ready to answer from the evidence already collected.",
                config.limits.max_tool_calls
            ))]);
        }
    }
}

/// How one application attempt ended.
enum ApplyStep {
    Report(Box<edit::ApplyReport>),
    /// Cancelled and the engine confirmed the rollback.
    Cancelled,
    /// The deadline was reached and the engine confirmed the rollback.
    Deadline,
    /// The write was interrupted and its real outcome is not established.
    /// Nothing terminal may be recorded for it.
    Uncertain,
}

/// Why checkpointing is or is not available for one proposal.
enum CheckpointStorage {
    /// History is off: the owner explicitly asked for nothing on disk.
    Disabled,
    /// The store is open; durable intent can be persisted.
    Ready(crate::checkpoint::CheckpointStore),
    /// Storage was requested but could not be initialized. This is a failure,
    /// never the same thing as an intentional history-off session.
    Failed(String),
}

/// Durable checkpointing for one edit proposal.
///
/// Recording a proposal or verification is best-effort (nothing is written
/// yet); recording the start of a write is not: if the intent cannot be
/// persisted, the write does not happen. A failure after the write is kept and
/// reported - the record stays `Applying`, so recovery treats it as uncertain
/// instead of assuming it never happened.
struct CheckpointLog {
    storage: CheckpointStorage,
    run_id: String,
    /// The first persistence error, so a later required write fails closed.
    error: std::cell::RefCell<Option<String>>,
}

impl CheckpointLog {
    fn for_proposal(
        dir: Option<&std::path::Path>,
        run_id: &str,
        proposal: &edit::EditProposal,
    ) -> Self {
        let storage = match dir {
            None => CheckpointStorage::Disabled,
            Some(dir) => match crate::checkpoint::CheckpointStore::open(dir) {
                Ok(store) => CheckpointStorage::Ready(store),
                Err(error) => CheckpointStorage::Failed(error),
            },
        };
        Self {
            storage,
            run_id: format!("{run_id}-{}", proposal.proposal_id),
            error: std::cell::RefCell::new(None),
        }
    }

    fn record(
        &self,
        result: Result<Option<crate::checkpoint::Checkpoint>, String>,
    ) -> Result<(), String> {
        match result {
            Ok(_) => Ok(()),
            Err(error) => {
                let mut slot = self.error.borrow_mut();
                if slot.is_none() {
                    *slot = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    /// The store when one is usable, or the reason it is not.
    fn store(&self) -> Result<Option<&crate::checkpoint::CheckpointStore>, String> {
        match &self.storage {
            CheckpointStorage::Disabled => Ok(None),
            CheckpointStorage::Ready(store) => {
                if let Some(error) = self.error.borrow().as_ref() {
                    return Err(format!("checkpoint persistence failed earlier: {error}"));
                }
                Ok(Some(store))
            }
            CheckpointStorage::Failed(error) => {
                Err(format!("checkpoint storage is unavailable ({error})"))
            }
        }
    }

    fn begin(
        &self,
        workspace_id: &str,
        proposal: &edit::EditProposal,
        selection: &[usize],
    ) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        let latest = match store.load_latest(&self.run_id) {
            Ok(latest) => latest,
            Err(error) => return self.record(Err(error)),
        };
        if latest.is_some() {
            return Ok(());
        }
        let patches = checkpoint_patches(proposal, selection);
        self.record(store.begin(crate::checkpoint::CheckpointStart {
            run_id: self.run_id.clone(),
            workspace_id: workspace_id.to_string(),
            workspace_digest: checkpoint_inputs_digest(workspace_id, proposal),
            proposal_id: proposal.proposal_id.clone(),
            candidate_digest: proposal.binding(),
            patches,
        }))
    }

    fn verified(&self, report: &VerificationReport) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        if store.load_latest(&self.run_id).ok().flatten().is_none() {
            // Nothing was recorded to advance; the write path fails closed
            // separately if storage is still broken.
            return Ok(());
        }
        let evidence = report.evidence.as_ref();
        let snapshot_digest = crate::sha256::sha256_hex(
            evidence
                .map(|evidence| evidence.request_fingerprints.join("\n"))
                .unwrap_or_default()
                .as_bytes(),
        );
        let evidence_digest = crate::sha256::sha256_hex(
            evidence
                .map(|evidence| {
                    format!(
                        "{}\n{}",
                        evidence.outcome.label(),
                        evidence.receipt_identities.join("\n")
                    )
                })
                .unwrap_or_default()
                .as_bytes(),
        );
        self.record(store.transition(
            &self.run_id,
            crate::checkpoint::CheckpointChange::Verified {
                snapshot_digest,
                evidence_digest,
                approval_digest: None,
            },
        ))
    }

    /// Persist the write intent. Failure is returned: no durable intent, no
    /// write.
    fn applying(
        &self,
        operation_id: &str,
        approval_digest: &str,
        proposal: &edit::EditProposal,
        selection: &[usize],
    ) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        if store.load_latest(&self.run_id).ok().flatten().is_none() {
            self.begin(&proposal.workspace_id, proposal, selection)?;
        }
        // Bind the approval before the write starts.
        self.record(store.transition(
            &self.run_id,
            crate::checkpoint::CheckpointChange::Approved {
                approval_digest: approval_digest.to_string(),
            },
        ))?;
        self.record(store.transition(
            &self.run_id,
            crate::checkpoint::CheckpointChange::Applying {
                operation_id: operation_id.to_string(),
                patches: checkpoint_patches(proposal, selection),
            },
        ))
    }

    fn applied(&self, report: &edit::ApplyReport) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        let receipts = report
            .applied
            .iter()
            .map(|patch| crate::checkpoint::PatchReceipt {
                path: patch.path.clone(),
                new_digest: patch.digest.clone(),
            })
            .collect();
        self.record(store.transition(
            &self.run_id,
            crate::checkpoint::CheckpointChange::Applied { receipts },
        ))
    }

    fn cancelled(&self) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        self.record(store.transition(&self.run_id, crate::checkpoint::CheckpointChange::Cancelled))
    }

    fn failed(&self, detail: &str) -> Result<(), String> {
        let Some(store) = self.store()? else {
            return Ok(());
        };
        self.record(store.transition(
            &self.run_id,
            crate::checkpoint::CheckpointChange::Failed {
                detail: detail.to_string(),
            },
        ))
    }
}

/// The exact patches a recovery would need to resume the approved write.
fn checkpoint_patches(
    proposal: &edit::EditProposal,
    selection: &[usize],
) -> Vec<crate::checkpoint::CheckpointPatch> {
    selection
        .iter()
        .filter_map(|index| {
            let patch = proposal.patches.get(*index)?;
            let bytes = proposal.proposed_bytes(*index)?;
            Some(crate::checkpoint::CheckpointPatch {
                path: patch.path.clone(),
                kind: patch.kind.label().to_string(),
                base_digest: patch.base_digest.clone(),
                new_digest: patch.new_digest.clone(),
                bytes: String::from_utf8_lossy(bytes).into_owned(),
            })
        })
        .collect()
}

/// Digest of the workspace inputs the candidate was prepared against. A
/// recovery recomputes it from the current files: any difference is stale.
fn checkpoint_inputs_digest(workspace_id: &str, proposal: &edit::EditProposal) -> String {
    let mut text = workspace_id.to_string();
    for patch in &proposal.patches {
        text.push('\n');
        text.push_str(&patch.path);
        text.push('\0');
        text.push_str(patch.base_digest.as_deref().unwrap_or("-"));
    }
    crate::sha256::sha256_hex(text.as_bytes())
}

/// Apply the reviewed subset, cancellable and deadline-bounded.
async fn apply_approved(
    scope: &Arc<AuthorizedScope>,
    proposal: &edit::EditProposal,
    answer: &edit::PatchReviewAnswer,
    cancel: &watch::Receiver<bool>,
    deadline: Option<tokio::time::Instant>,
) -> ApplyStep {
    let apply_token = Cancellation::new();
    let token_for_apply = apply_token.clone();
    let scope_for_apply = Arc::clone(scope);
    let proposal_for_apply = proposal.clone();
    let answer_for_apply = answer.clone();
    let mut applying = tokio::task::spawn_blocking(move || {
        edit::apply(
            &scope_for_apply,
            &proposal_for_apply,
            &answer_for_apply,
            &token_for_apply,
        )
    });
    let mut cancel_apply = cancel.clone();
    let interrupted = tokio::select! {
        biased;
        _ = cancel_apply.changed() => {
            apply_token.cancel();
            Some(Interrupt::Cancelled)
        }
        _ = until_deadline(deadline) => {
            apply_token.cancel();
            Some(Interrupt::Deadline)
        }
        result = &mut applying => return report_step(result, proposal),
    };
    // A cancelled blocking write is not assumed to be rolled back: it still
    // owns real files. Wait for the engine to observe the token and roll back,
    // bounded, so the caller records the truth instead of a guess.
    let Ok(result) = tokio::time::timeout(std::time::Duration::from_secs(5), applying).await else {
        return ApplyStep::Uncertain;
    };
    match (interrupted, report_step(result, proposal)) {
        // The write won the race and finished: that is the real outcome.
        (_, ApplyStep::Report(report)) if report.is_success() => ApplyStep::Report(report),
        (Some(Interrupt::Cancelled), ApplyStep::Report(report))
            if report.cancelled && report.rollback_failed.is_empty() =>
        {
            ApplyStep::Cancelled
        }
        (Some(Interrupt::Deadline), ApplyStep::Report(report))
            if report.cancelled && report.rollback_failed.is_empty() =>
        {
            ApplyStep::Deadline
        }
        _ => ApplyStep::Uncertain,
    }
}

/// Which interruption ended the wait.
enum Interrupt {
    Cancelled,
    Deadline,
}

fn report_step(
    result: Result<edit::ApplyReport, tokio::task::JoinError>,
    proposal: &edit::EditProposal,
) -> ApplyStep {
    match result {
        Ok(report) => ApplyStep::Report(Box::new(report)),
        Err(error) => ApplyStep::Report(Box::new(edit::ApplyReport::failed(
            proposal.proposal_id.clone(),
            ToolFailure::Io {
                path: None,
                message: format!("apply task failed: {error}"),
            },
        ))),
    }
}

fn verification_update(event: VerificationStageEvent) -> VerificationUpdate {
    match event {
        VerificationStageEvent::Preparing => VerificationUpdate::Preparing,
        VerificationStageEvent::ApprovalNeeded(approval) => {
            VerificationUpdate::ApprovalNeeded(approval)
        }
        VerificationStageEvent::StageStarted { capability } => {
            VerificationUpdate::StageStarted(capability)
        }
        VerificationStageEvent::StageFinished(result) => VerificationUpdate::StageFinished(result),
        VerificationStageEvent::CleaningUp => VerificationUpdate::CleaningUp,
    }
}

fn verification_failure(error: &VerificationError) -> Option<VerificationFailureKind> {
    match error {
        VerificationError::Toolchain(_) => Some(VerificationFailureKind::MissingToolchain),
        VerificationError::UnsupportedProject(_) | VerificationError::UnsupportedIsolation(_) => {
            Some(VerificationFailureKind::UnsupportedProject)
        }
        VerificationError::Cancelled => Some(VerificationFailureKind::Cancelled),
        VerificationError::Snapshot(_)
        | VerificationError::Limit(_)
        | VerificationError::UnsupportedCapability(_) => Some(VerificationFailureKind::Incomplete),
        VerificationError::NoCapabilities => None,
    }
}

/// Outcome of the edit branch for one tool call.
enum EditStep {
    /// Keep the observation (and optionally a verification note) and continue.
    Continue {
        outcome: Box<ToolOutcome>,
        note: Option<String>,
    },
    /// End the run.
    Stop(AgentStopReason),
}

/// How a wait on an owner prompt ended.
enum PromptWait<T> {
    Answered(T),
    Cancelled,
    Deadline,
}

fn repair_stop_reason(stop: RepairStop) -> AgentStopReason {
    let label = stop.label();
    if stop.is_budget() {
        AgentStopReason::BudgetExhausted(label)
    } else {
        AgentStopReason::NoProgress(label)
    }
}

/// How long one owner decision may take. It is bounded, but it is not
/// active-work time: the run deadline is extended by the actual wait.
pub const REVIEW_ALLOWANCE: Duration = Duration::from_secs(600);

async fn wait_patch(
    patches: &mut PatchGate,
    proposal: &edit::EditProposal,
    cancel: &watch::Receiver<bool>,
) -> PromptWait<PatchReviewAnswer> {
    let mut cancel_wait = cancel.clone();
    let review_deadline = tokio::time::Instant::now() + REVIEW_ALLOWANCE;
    tokio::select! {
        biased;
        _ = cancel_wait.changed() => PromptWait::Cancelled,
        _ = tokio::time::sleep_until(review_deadline) => PromptWait::Deadline,
        answer = patches.ask(proposal) => PromptWait::Answered(answer),
    }
}

async fn wait_final(
    finals: &mut FinalGate,
    request: &FinalReviewRequest,
    cancel: &watch::Receiver<bool>,
) -> PromptWait<FinalReviewAnswer> {
    let mut cancel_wait = cancel.clone();
    let review_deadline = tokio::time::Instant::now() + REVIEW_ALLOWANCE;
    tokio::select! {
        biased;
        _ = cancel_wait.changed() => PromptWait::Cancelled,
        _ = tokio::time::sleep_until(review_deadline) => PromptWait::Deadline,
        answer = finals.ask(request) => PromptWait::Answered(answer),
    }
}

/// Bounded, sanitized diagnostic text for the repair turn. It is built from the
/// structured findings only - never the raw compiler stream - and it is what
/// the observation byte budget is charged for.
fn repair_diagnostics(report: &VerificationReport) -> String {
    let findings = report.observation_text_bounded(3 * 1024);
    format!(
        "The verification did not pass; revise the proposed code.\n{findings}\n\
         Keep the original request and constraints. Do not remove or weaken tests, \
         do not add dependencies, and do not change files outside the original proposal."
    )
}

/// What follows a non-passing verification.
enum FailureNext {
    /// A bounded revision is expected; the note goes into the observation.
    Repair(String),
    /// Stop the run with this reason.
    Stop(AgentStopReason),
    /// Repair is disabled: report the failure and let the model answer.
    Blocked(String),
}

async fn decide_failure(
    report: &VerificationReport,
    proposal: &edit::EditProposal,
    repair: &mut RepairCoordinator,
    baseline: &mut Option<edit::EditProposal>,
    events: &mut Sender<AgentEvent>,
) -> FailureNext {
    let diagnostics = repair_diagnostics(report);
    match repair.after_verification(proposal, report, &diagnostics) {
        RepairDecision::Repair {
            revision,
            max_revisions,
        } => {
            emit(
                events,
                AgentEvent::Verification(Box::new(VerificationUpdate::Repairing {
                    revision,
                    max_revisions,
                })),
            )
            .await;
            // The bounded findings are what the next request carries: charge
            // them before the note enters the observation.
            if let Err(stop) = repair.charge_diagnostic_bytes(diagnostics.len() as u64) {
                emit(
                    events,
                    AgentEvent::Verification(Box::new(VerificationUpdate::RepairStopped {
                        reason: stop.label(),
                    })),
                )
                .await;
                return FailureNext::Stop(repair_stop_reason(stop));
            }
            *baseline = Some(proposal.clone());
            FailureNext::Repair(diagnostics)
        }
        RepairDecision::Stop(stop) => {
            emit(
                events,
                AgentEvent::Verification(Box::new(VerificationUpdate::RepairStopped {
                    reason: stop.label(),
                })),
            )
            .await;
            if repair.limits().is_enabled() {
                FailureNext::Stop(repair_stop_reason(stop))
            } else {
                FailureNext::Blocked(format!(
                    "application blocked: verification {}",
                    report.outcome.label()
                ))
            }
        }
    }
}

/// The final approval request's evidence, built only from the actual report.
fn final_context(
    report: &VerificationReport,
    selection: &[usize],
    unverified: bool,
    revision_warnings: &[String],
    attempts: Vec<String>,
) -> FinalReviewContext {
    let mut stage_lines = Vec::new();
    let mut diagnostic_lines = Vec::new();
    let mut warnings: Vec<String> = revision_warnings.to_vec();
    if let Some(evidence) = &report.evidence {
        for stage in &evidence.stages {
            stage_lines.push(format!(
                "{}: {} · {} · {:.1}s",
                stage.capability.label(),
                stage.outcome.label(),
                stage.summary,
                stage.duration_ms as f64 / 1000.0
            ));
            for diagnostic in stage.diagnostics.items.iter().take(8) {
                diagnostic_lines.push(diagnostic.line());
            }
            for test in stage.diagnostics.failed_tests.iter().take(8) {
                diagnostic_lines.push(format!("failing test: {test}"));
            }
        }
        if !evidence.skipped.is_empty() {
            warnings.push(format!(
                "not run: {}",
                evidence
                    .skipped
                    .iter()
                    .map(|capability| capability.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if evidence.unconfined_opt_in {
            warnings.push(String::from(
                "execution was NOT confined (explicit owner opt-in)",
            ));
        }
        if !evidence
            .cleanup
            .as_ref()
            .is_some_and(|cleanup| cleanup.is_complete())
        {
            warnings.push(String::from("snapshot cleanup was incomplete"));
        }
    }
    if unverified {
        warnings.push(String::from(
            "UNVERIFIED: applying writes code that was not compiled or tested",
        ));
    }
    FinalReviewContext {
        outcome: report.outcome,
        failure: report.failure,
        verified: report.is_verified(),
        unverified,
        evidence_digest: report
            .evidence
            .as_ref()
            .map(|evidence| evidence.inputs.digest())
            .unwrap_or_default(),
        verified_selection: selection.to_vec(),
        stage_lines,
        diagnostic_lines,
        attempt_lines: attempts,
        warnings,
    }
}

/// Mark an edit outcome as blocked by verification.
fn block_outcome(
    outcome: &mut ToolOutcome,
    proposal: &edit::EditProposal,
    report: &VerificationReport,
) {
    outcome.status = ToolStatus::Failed;
    let failure = ToolFailure::Refused {
        reason: format!(
            "the changes were not applied: verification did not pass ({})",
            report.outcome.label()
        ),
    };
    outcome.failure = Some(failure.clone());
    if let Some(edit) = &mut outcome.edit {
        edit.apply = Some(edit::ApplyReport::failed(
            proposal.proposal_id.clone(),
            failure,
        ));
    }
}

/// Resolve every `expected_observation` in an edit call to the complete
/// whole-file digest the engine recorded, after revalidating the live file.
///
/// A reference is accepted only when it names an observation of this run, is a
/// complete whole-file read, belongs to the same workspace, targets the same
/// canonical path, and the file's current bytes still hash to the observed
/// digest. Abbreviated or partial digests can never authorize a write.
fn resolve_edit_references(
    call: &mut AgentToolCall,
    observations: &[Observation],
    scope: &AuthorizedScope,
) -> Result<(), String> {
    use crate::tools::read::DigestScope;
    use crate::tools::scope::Expect;
    use std::io::Read;

    let AgentToolCall::ProposeEdits { args, .. } = call else {
        return Ok(());
    };
    for patch in &mut args.patches {
        let Some(reference) = patch.expected_observation.clone() else {
            continue;
        };
        let observation = observations
            .iter()
            .find(|observation| observation.evidence_id == reference)
            .ok_or_else(|| format!("{reference} is not an observation of this run"))?;
        if observation.outcome.workspace_id != scope.workspace_id() {
            return Err(format!(
                "{reference} belongs to another workspace and cannot authorize this edit"
            ));
        }
        let read = observation
            .outcome
            .read
            .as_ref()
            .ok_or_else(|| format!("{reference} is not a file read"))?;
        if read.digest_scope != DigestScope::WholeFile || read.truncated || !read.evidence.complete
        {
            return Err(format!(
                "{reference} is a partial or truncated read; read the whole file again before editing it"
            ));
        }
        let observed_path = scope
            .resolve_existing(&read.path, Expect::File)
            .map_err(|failure| failure.to_string())?;
        let patched_path = scope
            .resolve_existing(&patch.path, Expect::File)
            .map_err(|failure| failure.to_string())?;
        if observed_path != patched_path {
            return Err(format!(
                "{reference} observed {} but the patch targets {}",
                read.path, patch.path
            ));
        }
        let (mut file, metadata) = scope
            .open_file(&patched_path)
            .map_err(|failure| failure.to_string())?;
        if metadata.len() > 8 * 1024 * 1024 {
            return Err(format!(
                "{} is too large to revalidate against {reference}",
                patch.path
            ));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| format!("could not re-read {}: {error}", patch.path))?;
        let current = crate::tools::content_digest(&bytes);
        if !current.eq_ignore_ascii_case(&read.digest) {
            return Err(format!(
                "{} changed since {reference} was observed; read it again",
                patch.path
            ));
        }
        if let Some(expected) = &patch.expected_sha256 {
            if !expected.eq_ignore_ascii_case(&read.digest) {
                return Err(format!(
                    "expected_sha256 and {reference} disagree for {}",
                    patch.path
                ));
            }
        }
        patch.expected_sha256 = Some(read.digest.clone());
        patch.expected_observation = None;
    }
    Ok(())
}

/// One reviewed-and-verified candidate: selection, verification, final
/// approval bound to the exact bytes and evidence, live revalidation and the
/// write. Never writes before the final approval.
#[allow(clippy::too_many_arguments)]
async fn handle_edit_candidate(
    call: &AgentToolCall,
    mut outcome: ToolOutcome,
    scope: &Arc<AuthorizedScope>,
    workspace: &str,
    session: &VerificationSession,
    verification_gate: &mut VerificationGate,
    isolation_gate: &mut IsolationGate,
    unconfined_opt_in: &mut bool,
    final_gate: &mut FinalGate,
    patches: &mut PatchGate,
    repair: &mut RepairCoordinator,
    baseline: &mut Option<edit::EditProposal>,
    stats: &mut AgentStats,
    last_verification: &mut Option<VerificationOutcome>,
    cancel: &watch::Receiver<bool>,
    deadline: &mut Option<tokio::time::Instant>,
    run_id: &str,
    checkpoint_dir: Option<&std::path::Path>,
    events: &mut Sender<AgentEvent>,
) -> EditStep {
    const MAX_FINAL_ROUNDS: usize = 3;
    if !outcome.status.is_success() {
        return EditStep::Continue {
            outcome: Box::new(outcome),
            note: None,
        };
    }
    let Some(proposal) = outcome.edit.as_ref().map(|edit| edit.proposal.clone()) else {
        return EditStep::Continue {
            outcome: Box::new(outcome),
            note: None,
        };
    };

    // A revision is a new candidate, but it may not silently widen the task or
    // weaken its tests.
    let mut revision_warnings = Vec::new();
    if let Some(previous) = baseline.as_ref() {
        let guard = check_revision(previous, &proposal);
        if let Some(refusal) = guard.refusal {
            outcome.status = ToolStatus::Failed;
            let failure = ToolFailure::Refused {
                reason: format!("the revision was refused: {refusal}"),
            };
            outcome.failure = Some(failure.clone());
            if let Some(edit) = &mut outcome.edit {
                edit.apply = Some(edit::ApplyReport::failed(
                    proposal.proposal_id.clone(),
                    failure,
                ));
            }
            return EditStep::Continue {
                outcome: Box::new(outcome),
                note: Some(format!("[repair refused] {refusal}")),
            };
        }
        revision_warnings = guard.warnings;
        // A revision that repeats an earlier candidate is stopped before any
        // review or verification of it.
        if let Some(stop) = repair.precheck(&proposal) {
            emit(
                events,
                AgentEvent::Verification(Box::new(VerificationUpdate::RepairStopped {
                    reason: stop.label(),
                })),
            )
            .await;
            return EditStep::Stop(repair_stop_reason(stop));
        }
    }

    // The patches a revision prepared are repair work: charge them before
    // they are reviewed or verified.
    if baseline.is_some() {
        if let Err(stop) = repair.charge_edits(proposal.patch_count()) {
            emit(
                events,
                AgentEvent::Verification(Box::new(VerificationUpdate::RepairStopped {
                    reason: stop.label(),
                })),
            )
            .await;
            return EditStep::Stop(repair_stop_reason(stop));
        }
    }

    // 1. Initial candidate selection: which patches should be verified.
    let request = PatchReviewRequest::new(workspace, proposal.clone());
    emit(
        events,
        AgentEvent::PatchReviewNeeded {
            request: Box::new(request),
        },
    )
    .await;
    emit(events, AgentEvent::State(AgentState::AwaitingPatchReview)).await;
    // A durable record of the proposal before the owner reviews it: if this
    // process dies during review, verification or application, recovery can
    // say exactly what survived and what must not be repeated.
    let checkpoint = CheckpointLog::for_proposal(checkpoint_dir, run_id, &proposal);
    // Best-effort here: nothing is written yet, and the write path re-checks
    // storage before applying. A storage failure is never mistaken for an
    // intentional history-off session.
    let _ = checkpoint.begin(
        scope.workspace_id(),
        &proposal,
        &(0..proposal.patch_count()).collect::<Vec<_>>(),
    );
    if *cancel.borrow() {
        return EditStep::Stop(AgentStopReason::Cancelled);
    }
    // Measured on the same clock as the run deadline: the wait is added back
    // to it exactly, and tests can control that clock deterministically.
    let review_started = tokio::time::Instant::now();
    let answer = match wait_patch(patches, &proposal, cancel).await {
        PromptWait::Answered(answer) => answer,
        PromptWait::Cancelled => return EditStep::Stop(AgentStopReason::Cancelled),
        PromptWait::Deadline => {
            return EditStep::Stop(AgentStopReason::BudgetExhausted(String::from(
                "the review waited too long",
            )))
        }
    };
    let review_waited = review_started.elapsed();
    stats.review_ms += review_waited.as_millis() as u64;
    *deadline = (*deadline).map(|deadline| deadline + review_waited);
    if *cancel.borrow() {
        return EditStep::Stop(AgentStopReason::Cancelled);
    }
    let selected: Vec<usize> = answer
        .decisions
        .iter()
        .enumerate()
        .filter(|(_, decision)| **decision == edit::PatchDecision::Apply)
        .map(|(index, _)| index)
        .collect();
    if selected.is_empty() {
        emit(events, AgentEvent::State(AgentState::ApplyingChanges)).await;
        let report = edit::apply(scope, &proposal, &answer, &Cancellation::new());
        if let Some(edit) = &mut outcome.edit {
            if !report.is_success() {
                outcome.status = ToolStatus::Failed;
                outcome.failure = report.failure.clone();
            }
            edit.apply = Some(report);
        }
        return EditStep::Continue {
            outcome: Box::new(outcome),
            note: Some(String::from(
                "the owner rejected the proposal; nothing was written",
            )),
        };
    }

    // 2. Verify exactly the selected subset. The model may name extra
    // capabilities; the host-required checks are always included.
    let requested = match call {
        AgentToolCall::ProposeEdits { verification, .. } => verification.clone(),
        _ => Vec::new(),
    };
    let effective = session.effective_capabilities(&requested);
    let mut report = verify_proposal(
        session,
        verification_gate,
        isolation_gate,
        unconfined_opt_in,
        scope,
        &proposal,
        &selected,
        &effective,
        repair,
        cancel.clone(),
        events,
    )
    .await;
    *last_verification = Some(report.outcome);
    let _ = checkpoint.verified(&report);
    // Owner time spent approving stages is not active work.
    if let Some(evidence) = report.evidence.as_ref() {
        let waited = std::time::Duration::from_millis(evidence.approval_ms);
        *deadline = (*deadline).map(|deadline| deadline + waited);
    }
    if *cancel.borrow() || report.outcome == VerificationOutcome::Cancelled {
        return EditStep::Stop(AgentStopReason::Cancelled);
    }
    // A launch budget exhausted during the run is the stop reason, not an
    // unrepairable verification outcome.
    if let Some(stop) = repair.take_stop() {
        return EditStep::Stop(repair_stop_reason(stop));
    }
    let mut permitted = session.policy.permits_apply(report.outcome);
    if !permitted {
        match decide_failure(&report, &proposal, repair, baseline, events).await {
            FailureNext::Repair(note) => {
                stats.repair_revisions += 1;
                block_outcome(&mut outcome, &proposal, &report);
                return EditStep::Continue {
                    outcome: Box::new(outcome),
                    note: Some(note),
                };
            }
            FailureNext::Stop(reason) => return EditStep::Stop(reason),
            FailureNext::Blocked(note) => {
                block_outcome(&mut outcome, &proposal, &report);
                return EditStep::Continue {
                    outcome: Box::new(outcome),
                    note: Some(note),
                };
            }
        }
    }

    // 3. Final write approval, bound to the exact verified bytes and evidence.
    let mut verified_selection = selected;
    let mut rounds = 0usize;
    loop {
        rounds += 1;
        if rounds > MAX_FINAL_ROUNDS {
            return EditStep::Stop(AgentStopReason::NoProgress(String::from(
                "the final review did not converge on one verified subset",
            )));
        }
        let unverified = !report.is_verified() && permitted;
        let context = final_context(
            &report,
            &verified_selection,
            unverified,
            &revision_warnings,
            repair.attempt_lines(),
        );
        let request = FinalReviewRequest {
            workspace: workspace.to_string(),
            proposal: proposal.clone(),
            context,
        };
        let binding = request.binding();
        emit(
            events,
            AgentEvent::FinalReviewNeeded {
                request: Box::new(request.clone()),
            },
        )
        .await;
        emit(events, AgentEvent::State(AgentState::AwaitingFinalReview)).await;
        let final_started = tokio::time::Instant::now();
        let answer = match wait_final(final_gate, &request, cancel).await {
            PromptWait::Answered(answer) => answer,
            PromptWait::Cancelled => return EditStep::Stop(AgentStopReason::Cancelled),
            PromptWait::Deadline => {
                return EditStep::Stop(AgentStopReason::BudgetExhausted(String::from(
                    "the review waited too long",
                )))
            }
        };
        let final_waited = final_started.elapsed();
        *deadline = (*deadline).map(|deadline| deadline + final_waited);
        // The answer must be bound to exactly what was shown.
        if answer.proposal_id != proposal.proposal_id
            || answer.binding != binding
            || answer.decisions.len() != proposal.patch_count()
        {
            block_outcome(&mut outcome, &proposal, &report);
            return EditStep::Continue {
                outcome: Box::new(outcome),
                note: Some(String::from(
                    "the final approval did not match the reviewed changes; nothing was written",
                )),
            };
        }
        let final_selected = answer.selected();
        if final_selected.is_empty() {
            block_outcome(&mut outcome, &proposal, &report);
            return EditStep::Continue {
                outcome: Box::new(outcome),
                note: Some(String::from(
                    "the owner declined at the final review; nothing was written",
                )),
            };
        }
        if final_selected != verified_selection {
            // A changed subset requires its own verification before it can be
            // written - the earlier evidence covered different bytes.
            verified_selection = final_selected;
            report = verify_proposal(
                session,
                verification_gate,
                isolation_gate,
                unconfined_opt_in,
                scope,
                &proposal,
                &verified_selection,
                &effective,
                repair,
                cancel.clone(),
                events,
            )
            .await;
            *last_verification = Some(report.outcome);
            let _ = checkpoint.verified(&report);
            if *cancel.borrow() || report.outcome == VerificationOutcome::Cancelled {
                return EditStep::Stop(AgentStopReason::Cancelled);
            }
            if let Some(stop) = repair.take_stop() {
                return EditStep::Stop(repair_stop_reason(stop));
            }
            permitted = session.policy.permits_apply(report.outcome);
            if !permitted {
                match decide_failure(&report, &proposal, repair, baseline, events).await {
                    FailureNext::Repair(note) => {
                        stats.repair_revisions += 1;
                        block_outcome(&mut outcome, &proposal, &report);
                        return EditStep::Continue {
                            outcome: Box::new(outcome),
                            note: Some(note),
                        };
                    }
                    FailureNext::Stop(reason) => return EditStep::Stop(reason),
                    FailureNext::Blocked(note) => {
                        block_outcome(&mut outcome, &proposal, &report);
                        return EditStep::Continue {
                            outcome: Box::new(outcome),
                            note: Some(note),
                        };
                    }
                }
            }
            continue;
        }

        // 4. Recompute every live input against the verified base immediately
        // before the write. A changed input invalidates the evidence. When no
        // verification evidence exists at all (verification disabled for a
        // non-Rust project), the final approval plus the edit engine's own
        // binding re-checks remain the authorization.
        if let Some(evidence) = report.evidence.as_ref() {
            let Some(verifier) = session.verifier.as_ref() else {
                block_outcome(&mut outcome, &proposal, &report);
                return EditStep::Continue {
                    outcome: Box::new(outcome),
                    note: Some(String::from("no verifier exists; nothing was written")),
                };
            };
            let revalidation = verifier.revalidate(
                scope,
                &proposal,
                &verified_selection,
                evidence,
                session.policy,
                &Cancellation::new(),
            );
            if !revalidation.is_valid() {
                return EditStep::Stop(AgentStopReason::NoProgress(format!(
                    "verification evidence is no longer valid before application: {}",
                    revalidation.summary()
                )));
            }
        }

        // 5. Apply exactly the approved subset, re-checking every binding.
        emit(events, AgentEvent::State(AgentState::ApplyingChanges)).await;
        let apply_answer = PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: (0..proposal.patch_count())
                .map(|index| {
                    if verified_selection.contains(&index) {
                        edit::PatchDecision::Apply
                    } else {
                        edit::PatchDecision::Reject
                    }
                })
                .collect(),
        };
        // The durable write intent: operation identity bound to the approved
        // binding and the exact subset. If it cannot be persisted, nothing is
        // written - an unrecorded write could be repeated after a crash.
        let operation_id = format!(
            "apply-{}-{}",
            proposal.proposal_id,
            &crate::sha256::sha256_hex(format!("{binding}:{verified_selection:?}").as_bytes())
                [..12]
        );
        if let Err(error) =
            checkpoint.applying(&operation_id, &binding, &proposal, &verified_selection)
        {
            block_outcome(&mut outcome, &proposal, &report);
            return EditStep::Continue {
                outcome: Box::new(outcome),
                note: Some(format!(
                    "a recovery checkpoint could not be written ({error}); nothing was written"
                )),
            };
        }
        // The outcome of persisting the write's completion, reported honestly
        // instead of dropped.
        let mut checkpoint_warning: Option<String> = None;
        match apply_approved(scope, &proposal, &apply_answer, cancel, *deadline).await {
            ApplyStep::Report(apply_report) => {
                let apply_report = *apply_report;
                if apply_report.is_success() {
                    if let Err(error) = checkpoint.applied(&apply_report) {
                        // The write happened but its receipt did not. The
                        // record stays Applying, so a later recovery shows it
                        // as uncertain and never repeats it.
                        checkpoint_warning = Some(format!(
                            "the changes were applied, but the completion receipt could not be saved ({error}); a later recovery will show the write as needing reconciliation"
                        ));
                    }
                } else if apply_report.cancelled {
                    if apply_report.rollback_failed.is_empty() {
                        let _ = checkpoint.cancelled();
                    } else {
                        checkpoint_warning = Some(String::from(
                            "the write was cancelled but some patches could not be rolled back; recovery will show it as needing reconciliation",
                        ));
                    }
                } else {
                    let _ = checkpoint.failed(
                        apply_report
                            .failure
                            .as_ref()
                            .map(|failure| failure.label())
                            .unwrap_or("the write failed"),
                    );
                }
                if !apply_report.is_success() {
                    outcome.status = ToolStatus::Failed;
                    outcome.failure = apply_report.failure.clone();
                }
                if let Some(edit) = &mut outcome.edit {
                    edit.apply = Some(apply_report);
                }
            }
            ApplyStep::Cancelled => {
                let _ = checkpoint.cancelled();
                return EditStep::Stop(AgentStopReason::Cancelled);
            }
            ApplyStep::Deadline => {
                let _ = checkpoint.failed("the run deadline was reached during the write");
                return EditStep::Stop(AgentStopReason::BudgetExhausted(String::from(
                    "run deadline reached",
                )));
            }
            ApplyStep::Uncertain => {
                // The write may still be running: record nothing terminal.
                return EditStep::Stop(AgentStopReason::NoProgress(String::from(
                    "the write was interrupted and its outcome is unknown; recovery will not repeat it",
                )));
            }
        }
        *baseline = None;
        // The repair cycle is over: later work (the closing answer) belongs
        // to the task, not to the repair budget.
        repair.end_cycle();
        let mut note = if report.is_verified() {
            format!("verified and applied ({})", report.outcome.label())
        } else {
            format!(
                "applied WITHOUT successful verification ({}) - explicitly approved",
                report.outcome.label()
            )
        };
        if let Some(warning) = checkpoint_warning {
            note.push_str(&format!("\n[checkpoint] {warning}"));
        }
        return EditStep::Continue {
            outcome: Box::new(outcome),
            note: Some(note),
        };
    }
}

/// Stage the snapshot, ask the owner about each exact program through the
/// gate, run them, and return a typed report. Progress reaches the client
/// through the agent event channel as it happens.
#[allow(clippy::too_many_arguments)]
async fn verify_proposal(
    session: &VerificationSession,
    gate: &mut VerificationGate,
    isolation: &mut IsolationGate,
    unconfined_opt_in: &mut bool,
    scope: &Arc<AuthorizedScope>,
    proposal: &edit::EditProposal,
    selected: &[usize],
    requested: &[VerificationCapability],
    repair: &mut RepairCoordinator,
    cancel: watch::Receiver<bool>,
    events: &mut Sender<AgentEvent>,
) -> VerificationReport {
    let finish = |report: VerificationReport| VerificationUpdate::Finished(Box::new(report));
    let Some(mut verifier) = session.verifier.clone() else {
        let outcome = if session.unavailable.is_some() {
            VerificationOutcome::ToolchainUnavailable
        } else {
            VerificationOutcome::NotRequested
        };
        let failure = (outcome == VerificationOutcome::ToolchainUnavailable)
            .then_some(VerificationFailureKind::MissingToolchain);
        let report = VerificationReport::unavailable(
            outcome,
            failure,
            session
                .unavailable
                .clone()
                .unwrap_or_else(|| String::from("verification is not configured for this run")),
        );
        emit(
            events,
            AgentEvent::Verification(Box::new(finish(report.clone()))),
        )
        .await;
        return report;
    };

    // Confinement is the default for agent-generated code. When this host has
    // no backend, the owner is asked a separate, informed question - never
    // silently downgraded, and never as a retry after a failed confined run.
    if verifier.profile().isolation_mode() == IsolationMode::Confined
        && !VerificationProfile::host_supports_confined()
        && !*unconfined_opt_in
    {
        let opt_in = UnconfinedOptIn {
            workspace: scope.workspace_id().to_string(),
            profile: verifier.profile().name().to_string(),
            requested_isolation: String::from(
                "filesystem confined to the snapshot and read-only toolchain inputs, network denied",
            ),
            enforceable: crate::process_runtime::isolation_capabilities().summary(),
            stages: requested.to_vec(),
        };
        emit(
            events,
            AgentEvent::Verification(Box::new(VerificationUpdate::UnconfinedOptInNeeded(
                Box::new(opt_in.clone()),
            ))),
        )
        .await;
        let mut cancel_wait = cancel.clone();
        let approved = tokio::select! {
            biased;
            _ = cancel_wait.changed() => {
                let report = VerificationReport::unavailable(
                    VerificationOutcome::Cancelled,
                    Some(VerificationFailureKind::Cancelled),
                    String::from("verification was cancelled"),
                );
                emit(events, AgentEvent::Verification(Box::new(finish(report.clone())))).await;
                return report;
            }
            approved = isolation.ask(&opt_in) => approved,
        };
        if !approved {
            let report = VerificationReport::unavailable(
                VerificationOutcome::Unsupported,
                Some(VerificationFailureKind::Infrastructure),
                String::from(
                    "confinement is not enforceable on this host, and unconfined execution was not approved",
                ),
            );
            emit(
                events,
                AgentEvent::Verification(Box::new(finish(report.clone()))),
            )
            .await;
            return report;
        }
        *unconfined_opt_in = true;
    }
    if *unconfined_opt_in && verifier.profile().isolation_mode() != IsolationMode::TrustedHost {
        verifier = verifier.with_isolation(IsolationMode::TrustedHost);
    }

    // Preparation is cancellable: the watcher cancels the token the snapshot
    // builder checks per file.
    let token = Cancellation::new();
    let token_for_watch = token.clone();
    let mut cancel_watch = cancel.clone();
    let watcher = tokio::spawn(async move {
        let _ = cancel_watch.changed().await;
        token_for_watch.cancel();
    });
    let verifier_for_task = verifier.clone();
    let scope_for_task = Arc::clone(scope);
    let proposal_for_task = proposal.clone();
    let selected_for_task = selected.to_vec();
    let requested_for_task = requested.to_vec();
    let prepared = tokio::task::spawn_blocking(move || {
        verifier_for_task.prepare(
            &scope_for_task,
            &proposal_for_task,
            &selected_for_task,
            &requested_for_task,
            &SnapshotLimits::defaults(),
            &token,
        )
    })
    .await;
    watcher.abort();
    let prepared = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(error)) => {
            let report = VerificationReport::unavailable(
                error.outcome(),
                verification_failure(&error),
                error.to_string(),
            );
            emit(
                events,
                AgentEvent::Verification(Box::new(finish(report.clone()))),
            )
            .await;
            return report;
        }
        Err(error) => {
            let report = VerificationReport::unavailable(
                VerificationOutcome::Incomplete,
                Some(VerificationFailureKind::Infrastructure),
                format!("snapshot preparation task failed: {error}"),
            );
            emit(
                events,
                AgentEvent::Verification(Box::new(finish(report.clone()))),
            )
            .await;
            return report;
        }
    };

    // Relay engine progress into the agent's event stream without blocking
    // the verification thread.
    let (progress_tx, mut progress_rx) =
        tokio::sync::mpsc::unbounded_channel::<VerificationStageEvent>();
    let forward_events = events.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(stage_event) = progress_rx.recv().await {
            let update = verification_update(stage_event);
            if forward_events
                .send(AgentEvent::Verification(Box::new(update)))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let mut on_event = move |stage_event: VerificationStageEvent| {
        let _ = progress_tx.send(stage_event);
    };
    let evidence = verifier
        .run(
            prepared,
            gate,
            cancel,
            &mut on_event,
            Some(repair as &mut dyn crate::verification::LaunchBudget),
        )
        .await;
    drop(on_event);
    forwarder.await.ok();
    let report = VerificationReport::from_evidence(evidence);
    emit(
        events,
        AgentEvent::Verification(Box::new(finish(report.clone()))),
    )
    .await;
    report
}

/// Redacted run record suitable for a local receipt or journal.
pub fn run_receipt(outcome: &AgentOutcome, profile: &ProviderProfile) -> String {
    format!(
        "run={} provider={} protocol={} state={} stop={} requests={} tools={} repairs={} obs_bytes={} evidence=[{}]",
        outcome.run_id,
        profile.name,
        profile.capabilities.decision_protocol().label(),
        outcome.state.label(),
        outcome.stop.label(),
        outcome.stats.requests,
        outcome.stats.tool_calls,
        outcome.stats.repairs,
        outcome.stats.observation_bytes,
        outcome
            .observations
            .iter()
            .map(|observation| observation.evidence_id.clone())
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// Whether a tool outcome would be worth retrying with different arguments.
pub fn retryable(outcome: &ToolOutcome) -> bool {
    matches!(outcome.status, ToolStatus::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_explicit_and_ordered() {
        let limits = AgentLimits::defaults();
        assert_eq!(limits.max_tool_calls, 10);
        assert_eq!(limits.max_requests, 12);
        assert_eq!(limits.max_repairs, 2);
        assert!(limits.reserved_answer_bytes < limits.max_context_bytes);
        assert!(limits.deadline.is_some());
        let compact = AgentLimits::compact();
        assert!(compact.max_requests < limits.max_requests);
    }

    #[test]
    fn state_labels_and_terminals_are_complete() {
        for state in [
            AgentState::Idle,
            AgentState::Preparing,
            AgentState::WaitingForProvider,
            AgentState::ReceivingDecision,
            AgentState::AwaitingAuthorization,
            AgentState::AwaitingPatchReview,
            AgentState::AwaitingFinalReview,
            AgentState::AwaitingExecutionApproval,
            AgentState::AwaitingIsolationOptIn,
            AgentState::ExecutingTool,
            AgentState::ReceivingObservation,
            AgentState::GeneratingAnswer,
            AgentState::Completed,
            AgentState::Cancelled,
            AgentState::Failed,
            AgentState::BudgetExhausted,
        ] {
            assert!(!state.label().is_empty());
        }
        assert!(AgentState::Completed.is_terminal());
        assert!(!AgentState::ExecutingTool.is_terminal());
    }

    #[test]
    fn outcome_summary_and_receipt_are_content_free() {
        let outcome = AgentOutcome {
            run_id: String::from("run-1"),
            state: AgentState::Completed,
            stop: AgentStopReason::Completed,
            task: TaskOutcome::Completed,
            credential: CredentialOutcome::Unknown,
            answer: None,
            observations: Vec::new(),
            stats: AgentStats {
                requests: 2,
                tool_calls: 1,
                ..AgentStats::default()
            },
            partial_text: String::new(),
        };
        let summary = outcome.summary();
        assert!(summary.contains("completed"));
        let receipt = run_receipt(&outcome, &ProviderProfile::subq_savant_1_4());
        assert!(receipt.contains("run=run-1"));
        assert!(receipt.contains("requests=2"));
        assert!(!receipt.contains('\n'));
    }

    #[test]
    fn edit_intent_reads_negation_scope_not_just_verbs() {
        // The recorded reproduction: a read-only investigation.
        let read_only = edit_intent(
            "Investigate how Recall protects project information. Use Atlas.\n\
             Include a table and code excerpts.\n\nDo not modify any files.",
        );
        assert_eq!(read_only.verb, None, "{read_only:?}");
        assert!(read_only.read_only);
        assert!(!read_only.is_conflict());

        // A scoped prohibition keeps the positive request.
        let scoped = edit_intent("Fix the failing test in A but do not modify B.");
        assert_eq!(scoped.verb, Some("fix"));
        assert!(!scoped.read_only, "{scoped:?}");

        // Informational questions describe, they do not request.
        assert_eq!(edit_intent("Explain how to modify X.").verb, None);
        assert_eq!(edit_intent("What files would you change?").verb, None);

        // A plain change request stays one.
        assert_eq!(edit_intent("Create index.html").verb, Some("create"));

        // Quoted code is data, not an instruction.
        let quoted = edit_intent("Why does `rm -rf` delete everything? Explain `modify`.");
        assert_eq!(quoted.verb, None, "{quoted:?}");
        assert!(!quoted.read_only, "{quoted:?}");

        // A bare negation without a target is still a no-write instruction.
        assert!(edit_intent("Look around, then do not modify.").read_only);

        // A contradictory instruction is a conflict, never a guess.
        let conflict = edit_intent("Fix the bug but do not modify any files.");
        assert!(conflict.is_conflict(), "{conflict:?}");
    }
}
